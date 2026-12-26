//! The shared file clipboard: what each side remembers about copied files and
//! the decisions made on what the peer says. Everything here is plain data
//! and pure functions; the session code in core.rs does the sending.

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use peerdesk_proto::{
    ControlMessage, FileEntry, FileOffer, MAX_CLIP_FILES, MAX_CLIP_MESSAGE, Permissions,
};
use tokio::sync::{Notify, oneshot};

/// How long a paste waits for the other side to offer the files.
pub const OFFER_WAIT: Duration = Duration::from_secs(10 * 60);

/// Offers prepared for one announcement: an honest peer needs one.
pub const MAX_PREPARES: u32 = 3;

/// The least time between two jobs for the clipboard thread.
pub const JOB_GAP: Duration = Duration::from_millis(250);

/// Work for the thread that talks to the Windows clipboard. It has a queue of
/// its own because the session loop must never wait on that thread: while a
/// paste is blocked there, the answer it waits for comes through that loop.
#[derive(Debug, PartialEq)]
pub enum Job {
    Offer {
        id: u64,
        files: Vec<FileEntry>,
        cut: bool,
    },
    /// The peer holds something else now: its files go off the clipboard, a
    /// paste that has begun runs on.
    Withdraw,
    /// A permission went away or the session ended: no paste goes on.
    Clear,
    /// The peer's picture, fetched and re-encoded: `number` is the local
    /// number of its announcement.
    Picture {
        number: u64,
        png: Vec<u8>,
        pixels: peerdesk_clipboard::Pixels,
    },
}

/// The one job that may wait: a newer one replaces it (an offer after a
/// clear is the offer, a clear after an offer is the clear), so a peer that
/// floods announcements cannot fill memory.
#[derive(Default)]
struct Slot {
    job: Option<Job>,
    closed: bool,
}

pub struct Jobs {
    slot: Mutex<Slot>,
    wake: Notify,
}

impl Jobs {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            slot: Mutex::new(Slot::default()),
            wake: Notify::new(),
        })
    }

    /// Queue `job` in place of the one waiting (none after `close`).
    pub fn put(&self, job: Job) {
        let mut slot = self.slot.lock().unwrap();
        // A clear does all a withdrawal does, and more.
        let covered = job == Job::Withdraw && slot.job == Some(Job::Clear);
        if !slot.closed && !covered {
            slot.job = Some(job);
        }
        drop(slot);
        self.wake.notify_one();
    }

    /// No more jobs; the one waiting is still handed out.
    pub fn close(&self) {
        self.slot.lock().unwrap().closed = true;
        self.wake.notify_one();
    }

    /// The waiting job, or `None` once closed and empty.
    pub async fn next(&self) -> Option<Job> {
        loop {
            {
                let mut slot = self.slot.lock().unwrap();
                if let Some(job) = slot.job.take() {
                    return Some(job);
                }
                if slot.closed {
                    return None;
                }
            }
            self.wake.notified().await;
        }
    }
}

/// What we copied or cut, and what became of it.
pub struct Ours {
    pub seq: u32,
    pub cut: bool,
    pub paths: Vec<PathBuf>,
    pub files: Vec<FileEntry>,
    /// The offer made for it when somebody pasted (an ordinary offer).
    pub offer: Option<FileOffer>,
    /// An offer is being prepared: a second paste waits for it.
    pub preparing: bool,
    /// The peer accepted `offer`.
    pub accepted: bool,
    /// The peer took all of `offer`.
    pub delivered: bool,
    /// The originals went to the Recycle Bin (or were tried): once only.
    pub recycled: bool,
    /// How many times files were prepared for it.
    pub prepares: u32,
}

/// What the other side copied, as it is on our clipboard.
pub struct Theirs {
    pub seq: u32,
    pub cut: bool,
    pub files: Vec<FileEntry>,
    /// The folder the files were fetched into.
    pub cache: Option<PathBuf>,
    /// The peer was told that a cut was pasted.
    pub pasted_sent: bool,
}

#[derive(Default)]
pub struct ClipState {
    /// Queue of the clipboard thread; `None` before it starts.
    pub jobs: Option<Arc<Jobs>>,
    /// Our announcements are numbered; the latest number taken.
    pub last_seq: u32,
    pub ours: Option<Ours>,
    pub theirs: Option<Theirs>,
    /// The paste folders of earlier announcements, by number: a paste still
    /// reads from them, or a download still runs into them. Each goes when
    /// the clipboard lets go of its files (`released`).
    pub retired: HashMap<u32, PathBuf>,
    /// Pastes waiting for the peer's offer, by announcement. Dropping the
    /// sender fails the paste.
    pub fetching: HashMap<u32, oneshot::Sender<Option<FileOffer>>>,
}

impl ClipState {
    /// Replace (or take away) the peer's announcement; its paste folder is
    /// retired. Returns a folder to remove: one retired under the same number
    /// before, which only a peer that repeats its numbers can cause.
    pub fn set_theirs(&mut self, new: Option<Theirs>) -> Option<PathBuf> {
        let old = std::mem::replace(&mut self.theirs, new)?;
        self.retired.insert(old.seq, old.cache?)
    }

    /// No paste of announcement `seq` is left and none can come: returns its
    /// paste folder, to remove.
    pub fn released(&mut self, seq: u32) -> Option<PathBuf> {
        self.retired.remove(&seq).or_else(|| {
            let current = self.theirs.as_mut().filter(|t| t.seq == seq)?;
            current.cache.take()
        })
    }

    /// Everything the peer's announcements left in paste folders, forgotten.
    pub fn take_caches(&mut self) -> Vec<PathBuf> {
        let current = self.theirs.take().and_then(|t| t.cache);
        current
            .into_iter()
            .chain(self.retired.drain().map(|(_, folder)| folder))
            .collect()
    }

    /// A paste folder that is being removed because its fetch failed.
    pub fn forget_cache(&mut self, folder: &Path) {
        if let Some(t) = self.theirs.as_mut()
            && t.cache.as_deref() == Some(folder)
        {
            t.cache = None;
        }
        self.retired.retain(|_, f| f != folder);
    }
}

/// Whether another offer may be prepared for `ours`.
pub fn may_prepare(ours: &Ours) -> bool {
    ours.prepares < MAX_PREPARES
}

/// Copying and pasting files is part of the shared clipboard: its permission
/// is enough, the one for file transfer is about sending files directly.
pub fn allowed(p: Permissions) -> bool {
    p.clipboard
}

/// Whether `p` lets a transfer go on; `pasted`: it carries a paste of the
/// shared clipboard, and hangs on that permission alone.
pub fn may_transfer(p: Permissions, pasted: bool) -> bool {
    if pasted { allowed(p) } else { p.file_transfer }
}

/// The name of the folder if `f` stands for one with nothing in it.
pub fn empty_folder(f: &FileEntry) -> Option<&str> {
    f.name.strip_suffix('/')
}

/// What an offer carries of an announcement: everything but empty folders.
pub fn real_files(files: &[FileEntry]) -> impl Iterator<Item = &FileEntry> {
    files.iter().filter(|f| empty_folder(f).is_none())
}

/// Make the empty folders of an announcement in the paste folder.
pub fn make_empty_folders(files: &[FileEntry], folder: &Path) -> std::io::Result<()> {
    for name in files.iter().filter_map(empty_folder) {
        // Checked with the announcement; asked again, as it becomes a path.
        let name = peerdesk_transfer::sanitize_relative(name)
            .ok_or(std::io::ErrorKind::InvalidFilename)?;
        std::fs::create_dir_all(folder.join(name))?;
    }
    Ok(())
}

/// The first name that keeps `files` from being shared: the other side would
/// not save it, or it does not fit on its clipboard. All or none: a file left
/// out silently would be missing from the paste, and gone after a cut.
pub fn refused_name(files: &[FileEntry]) -> Option<&str> {
    let mut names = files.iter().map(|f| empty_folder(f).unwrap_or(&f.name));
    names.find(|n| {
        peerdesk_transfer::sanitize_relative(n).is_none() || !peerdesk_clipboard::name_fits(n)
    })
}

/// Whether an announcement is worth putting on a clipboard: asked for the
/// peer's, and for ours before it is sent. Not for an empty one (that takes
/// the earlier one back).
pub fn check_announcement(files: &[FileEntry]) -> Result<(), &'static str> {
    if files.is_empty() {
        return Err("no files");
    }
    if files.len() > MAX_CLIP_FILES {
        return Err("too many files");
    }
    if refused_name(files).is_some() {
        return Err("a file name we would not save or cannot show");
    }
    let mut seen = HashSet::new();
    let mut sum = 0u64;
    for f in files {
        let folder = empty_folder(f);
        if folder.is_some() && f.size != 0 {
            return Err("a folder with a size");
        }
        // Windows does not tell names apart by case.
        if !seen.insert(folder.unwrap_or(&f.name).to_lowercase()) {
            return Err("the same name twice");
        }
        sum = sum.checked_add(f.size).ok_or("sizes do not add up")?;
    }
    // A name that is also a folder of another one cannot both be written, and a
    // folder with something in it is not empty.
    for f in files {
        let lower = empty_folder(f).unwrap_or(&f.name).to_lowercase();
        let mut at = 0;
        while let Some(i) = lower[at..].find('/') {
            at += i;
            if seen.contains(&lower[..at]) {
                return Err("a file and a folder with the same name");
            }
            at += 1;
        }
    }
    Ok(())
}

/// The message announcing `files`, if it fits a control frame.
pub fn announcement(seq: u32, cut: bool, files: Vec<FileEntry>) -> Option<ControlMessage> {
    if files.is_empty() || files.len() > MAX_CLIP_FILES {
        return None;
    }
    let msg = ControlMessage::ClipboardFiles { seq, cut, files };
    (msg.encode().ok()?.len() <= MAX_CLIP_MESSAGE).then_some(msg)
}

/// The same names in the same order with the same sizes; an offer has no empty
/// folders.
pub fn same_files(announced: &[FileEntry], offered: &[FileEntry]) -> bool {
    real_files(announced).eq(offered)
}

/// Whether the peer pasting a cut of ours lets us move the originals away.
/// This deletes on the peer's say-so, so every condition counts: it is the
/// announcement we hold, it was a cut, the peer took the files (empty folders
/// alone have none to take), and it was not done before.
pub fn may_recycle(ours: Option<&Ours>, seq: u32) -> bool {
    ours.is_some_and(|o| {
        let taken = o.delivered || real_files(&o.files).next().is_none();
        o.seq == seq && o.cut && taken && !o.recycled
    })
}

/// Whether a peer's fetch of announcement `seq` can be served at all.
pub fn may_fetch(ours: Option<&Ours>, seq: u32) -> bool {
    ours.is_some_and(|o| o.seq == seq && !o.recycled)
}

/// What the test switch `PEERDESK_CLIP` allows, for trying both directions on
/// one computer whose clipboard both copies share.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Both,
    /// Never put the peer's files on the clipboard.
    SendOnly,
    /// Ignore what is copied here.
    ReceiveOnly,
}

/// Only honoured in a test copy (`PEERDESK_INSTANCE` set).
pub fn mode(instance_set: bool, value: Option<&str>) -> Mode {
    match (instance_set, value) {
        (true, Some("send")) => Mode::SendOnly,
        (true, Some("receive")) => Mode::ReceiveOnly,
        _ => Mode::Both,
    }
}

pub fn current_mode() -> Mode {
    mode(
        std::env::var_os("PEERDESK_INSTANCE").is_some(),
        std::env::var("PEERDESK_CLIP").ok().as_deref(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(list: &[(&str, u64)]) -> Vec<FileEntry> {
        list.iter()
            .map(|(name, size)| FileEntry {
                name: (*name).into(),
                size: *size,
            })
            .collect()
    }

    fn ours(cut: bool) -> Ours {
        Ours {
            seq: 5,
            cut,
            paths: Vec::new(),
            files: files(&[("a.txt", 1)]),
            offer: None,
            preparing: false,
            accepted: true,
            delivered: true,
            recycled: false,
            prepares: 0,
        }
    }

    #[test]
    fn announcements_are_checked() {
        assert!(check_announcement(&files(&[("a.txt", 1), ("d/b.txt", 2)])).is_ok());
        assert!(check_announcement(&[]).is_err());
        assert!(check_announcement(&files(&[("../x", 1)])).is_err());
        assert!(check_announcement(&files(&[("C:/x", 1)])).is_err());
        assert!(check_announcement(&files(&[("A.txt", 1), ("a.TXT", 1)])).is_err());
        assert!(check_announcement(&files(&[("a", u64::MAX), ("b", 1)])).is_err());
        assert!(check_announcement(&files(&[("a", 1), ("A/b", 1)])).is_err());
        assert!(check_announcement(&files(&[("d/a", 1), ("d/b", 1), ("d", 1)])).is_err());
        let many: Vec<_> = (0..=MAX_CLIP_FILES).map(|i| (format!("f{i}"), 1)).collect();
        let many: Vec<_> = many.iter().map(|(n, s)| (n.as_str(), *s)).collect();
        assert!(check_announcement(&files(&many[..MAX_CLIP_FILES])).is_ok());
        assert!(check_announcement(&files(&many)).is_err());
    }

    #[test]
    fn empty_folders_are_announced_but_not_offered() {
        let list = files(&[("a.txt", 0), ("hollow/", 0), ("d/in/", 0), ("d/b", 1)]);
        assert!(check_announcement(&list).is_ok());
        assert_eq!(refused_name(&list), None);
        assert!(same_files(&list, &files(&[("a.txt", 0), ("d/b", 1)])));
        assert!(!same_files(&list, &list));
        for bad in [
            vec![("hollow/", 1)],
            vec![("/", 0)],
            vec![("../", 0)],
            vec![("a/../b/", 0)],
            vec![("x//", 0)],
            vec![("d/", 0), ("D", 1)],
            vec![("d/", 0), ("d/a", 1)],
        ] {
            assert!(check_announcement(&files(&bad)).is_err(), "{bad:?}");
        }
        // A cut of empty folders alone: there is no offer the peer could take.
        let mut o = ours(true);
        o.delivered = false;
        assert!(!may_recycle(Some(&o), 5));
        o.files = files(&[("hollow/", 0)]);
        assert!(may_recycle(Some(&o), 5));

        let dir = std::env::temp_dir().join(format!("pd-hollow-{}", std::process::id()));
        make_empty_folders(&list, &dir).unwrap();
        assert!(dir.join("hollow").is_dir() && dir.join("d/in").is_dir());
        assert!(!dir.join("a.txt").exists());
        assert!(make_empty_folders(&files(&[("../out/", 0)]), &dir).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_name_that_cannot_be_pasted_stops_the_whole_copy() {
        // Each part is short enough, together they do not fit the clipboard.
        let deep = format!("{}/{}", "d".repeat(130), "f".repeat(130));
        let list = files(&[("ok.txt", 1), (&deep, 1)]);
        assert_eq!(refused_name(&list), Some(deep.as_str()));
        assert!(check_announcement(&list).is_err());
        assert_eq!(refused_name(&list[..1]), None);
        let list = files(&[("a\u{202E}b", 1)]);
        assert_eq!(refused_name(&list), Some("a\u{202E}b"));
    }

    #[test]
    fn each_transfer_hangs_on_its_own_permission() {
        let p = |clipboard, file_transfer| Permissions {
            clipboard,
            file_transfer,
            ..Permissions::VIEW_ONLY
        };
        // Copying files needs no other permission than the clipboard.
        assert!(allowed(p(true, false)) && may_transfer(p(true, false), true));
        assert!(!may_transfer(p(true, false), false));
        assert!(!allowed(p(false, true)) && !may_transfer(p(false, true), true));
        assert!(may_transfer(p(false, true), false));
    }

    #[test]
    fn announcements_must_fit_a_frame() {
        assert!(announcement(1, false, files(&[("a.txt", 1)])).is_some());
        assert!(announcement(1, false, Vec::new()).is_none());
        // 500 names of 200 bytes are about 100 KB.
        let long = "x".repeat(200);
        let list: Vec<_> = (0..MAX_CLIP_FILES).map(|i| format!("{long}{i}")).collect();
        let list: Vec<_> = list.iter().map(|n| (n.as_str(), 1)).collect();
        assert!(announcement(1, false, files(&list)).is_none());
        let list: Vec<_> = (0..=MAX_CLIP_FILES).map(|_| ("a", 1)).collect();
        assert!(announcement(1, false, files(&list)).is_none());
    }

    #[test]
    fn an_offer_must_list_what_was_announced() {
        let announced = files(&[("a.txt", 1), ("d/b.txt", 2)]);
        assert!(same_files(
            &announced,
            &files(&[("a.txt", 1), ("d/b.txt", 2)])
        ));
        // Other size, other name, other order, one more, one less.
        assert!(!same_files(
            &announced,
            &files(&[("a.txt", 1), ("d/b.txt", 3)])
        ));
        assert!(!same_files(
            &announced,
            &files(&[("a.txt", 1), ("d/c.txt", 2)])
        ));
        assert!(!same_files(
            &announced,
            &files(&[("d/b.txt", 2), ("a.txt", 1)])
        ));
        assert!(!same_files(
            &announced,
            &files(&[("a.txt", 1), ("d/b.txt", 2), ("e", 0)])
        ));
        assert!(!same_files(&announced, &files(&[("a.txt", 1)])));
    }

    #[test]
    fn originals_go_only_when_everything_says_so() {
        assert!(may_recycle(Some(&ours(true)), 5));
        // Not the announcement we hold, or none.
        assert!(!may_recycle(Some(&ours(true)), 4));
        assert!(!may_recycle(None, 5));
        // A copy, not a cut.
        assert!(!may_recycle(Some(&ours(false)), 5));
        // Nothing was transferred.
        let mut o = ours(true);
        o.delivered = false;
        assert!(!may_recycle(Some(&o), 5));
        // Already done.
        let mut o = ours(true);
        o.recycled = true;
        assert!(!may_recycle(Some(&o), 5));
    }

    #[test]
    fn files_that_went_are_not_served_again() {
        assert!(may_fetch(Some(&ours(true)), 5));
        assert!(!may_fetch(Some(&ours(true)), 6));
        assert!(!may_fetch(None, 5));
        let mut o = ours(true);
        o.recycled = true;
        assert!(!may_fetch(Some(&o), 5));
    }

    fn waiting(jobs: &Jobs) -> Option<Job> {
        jobs.slot.lock().unwrap().job.take()
    }

    fn offer_job(id: u64) -> Job {
        Job::Offer {
            id,
            files: Vec::new(),
            cut: false,
        }
    }

    #[test]
    fn only_the_latest_job_waits() {
        let jobs = Jobs::new();
        jobs.put(offer_job(1));
        jobs.put(offer_job(2));
        assert_eq!(waiting(&jobs), Some(offer_job(2)));
        assert_eq!(waiting(&jobs), None);
        // An offer after a clear is the offer, a clear after an offer the clear.
        jobs.put(Job::Clear);
        jobs.put(offer_job(3));
        assert_eq!(waiting(&jobs), Some(offer_job(3)));
        jobs.put(offer_job(4));
        jobs.put(Job::Clear);
        assert_eq!(waiting(&jobs), Some(Job::Clear));
        // A withdrawal takes an offer's place, but not that of a clear.
        jobs.put(offer_job(4));
        jobs.put(Job::Withdraw);
        assert_eq!(waiting(&jobs), Some(Job::Withdraw));
        jobs.put(Job::Clear);
        jobs.put(Job::Withdraw);
        assert_eq!(waiting(&jobs), Some(Job::Clear));
        // Closed: what waits is still handed out, nothing new is taken.
        jobs.put(Job::Clear);
        jobs.close();
        jobs.put(offer_job(5));
        assert_eq!(waiting(&jobs), Some(Job::Clear));
    }

    #[test]
    fn the_job_waiting_when_the_queue_closes_is_handed_out_then_it_ends() {
        let jobs = Jobs::new();
        jobs.put(Job::Clear);
        jobs.close();
        tauri::async_runtime::block_on(async {
            assert_eq!(jobs.next().await, Some(Job::Clear));
            assert_eq!(jobs.next().await, None);
        });
    }

    fn theirs(seq: u32, cache: Option<&str>) -> Theirs {
        Theirs {
            seq,
            cut: false,
            files: Vec::new(),
            cache: cache.map(PathBuf::from),
            pasted_sent: false,
        }
    }

    #[test]
    fn a_paste_folder_stays_until_its_files_are_released() {
        let mut c = ClipState {
            theirs: Some(theirs(1, Some("a"))),
            ..ClipState::default()
        };
        // However many announcements follow: a paste may still read from it.
        assert_eq!(c.set_theirs(Some(theirs(2, None))), None);
        assert_eq!(c.set_theirs(Some(theirs(3, Some("c")))), None);
        assert_eq!(c.set_theirs(Some(theirs(4, Some("d")))), None);
        assert_eq!(c.released(1), Some("a".into()));
        assert_eq!(c.released(1), None);
        // Nothing was fetched for that one.
        assert_eq!(c.released(2), None);
        // Released first, replaced afterwards.
        assert_eq!(c.released(4), Some("d".into()));
        assert_eq!(c.set_theirs(None), None);
        assert_eq!(c.released(3), Some("c".into()));
        assert!(c.retired.is_empty());
        // A peer that repeats a number loses the older folder.
        c.theirs = Some(theirs(5, Some("e")));
        assert_eq!(c.set_theirs(Some(theirs(5, Some("f")))), None);
        assert_eq!(c.set_theirs(None), Some("e".into()));
    }

    #[test]
    fn stopping_collects_all_the_folders() {
        let mut c = ClipState {
            theirs: Some(theirs(1, Some("a"))),
            ..ClipState::default()
        };
        c.set_theirs(Some(theirs(2, Some("b"))));
        c.set_theirs(Some(theirs(3, Some("c"))));
        let mut all = c.take_caches();
        all.sort();
        assert_eq!(all, ["a", "b", "c"].map(PathBuf::from));
        assert!(c.theirs.is_none() && c.retired.is_empty());
    }

    #[test]
    fn a_failed_fetch_forgets_its_folder() {
        let mut c = ClipState {
            theirs: Some(theirs(2, Some("a"))),
            retired: HashMap::from([(1, "b".into())]),
            ..ClipState::default()
        };
        c.forget_cache(Path::new("a"));
        assert!(c.theirs.as_ref().unwrap().cache.is_none());
        assert_eq!(c.retired.len(), 1);
        c.forget_cache(Path::new("b"));
        assert!(c.retired.is_empty());
    }

    #[test]
    fn offers_are_prepared_a_few_times_at_most() {
        let mut o = ours(true);
        assert!(may_prepare(&o));
        o.prepares = MAX_PREPARES - 1;
        assert!(may_prepare(&o));
        o.prepares = MAX_PREPARES;
        assert!(!may_prepare(&o));
    }

    #[test]
    fn the_test_switch_needs_a_test_copy() {
        assert_eq!(mode(true, Some("send")), Mode::SendOnly);
        assert_eq!(mode(true, Some("receive")), Mode::ReceiveOnly);
        assert_eq!(mode(true, Some("both")), Mode::Both);
        assert_eq!(mode(true, None), Mode::Both);
        assert_eq!(mode(false, Some("send")), Mode::Both);
        assert_eq!(mode(false, Some("receive")), Mode::Both);
    }
}
