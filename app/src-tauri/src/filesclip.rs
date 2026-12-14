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
        if !slot.closed {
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
    /// The paste folder of the announcement before the current one: a paste
    /// still reading from it, or a download still running into it, survives
    /// one replacement.
    pub retired: Option<PathBuf>,
    /// Pastes waiting for the peer's offer, by announcement. Dropping the
    /// sender fails the paste.
    pub fetching: HashMap<u32, oneshot::Sender<Option<FileOffer>>>,
}

/// `cache` is the paste folder of an announcement that is going away: it
/// becomes the retired one. Returns the folder retired before, which can go now.
pub fn retire(retired: &mut Option<PathBuf>, cache: Option<PathBuf>) -> Option<PathBuf> {
    cache.and_then(|cache| retired.replace(cache))
}

impl ClipState {
    /// Replace (or take away) the peer's announcement. Returns a paste folder
    /// to remove.
    pub fn set_theirs(&mut self, new: Option<Theirs>) -> Option<PathBuf> {
        let old = std::mem::replace(&mut self.theirs, new);
        retire(&mut self.retired, old.and_then(|t| t.cache))
    }

    /// Everything the peer's announcements left in paste folders, forgotten.
    pub fn take_caches(&mut self) -> Vec<PathBuf> {
        let current = self.theirs.take().and_then(|t| t.cache);
        current.into_iter().chain(self.retired.take()).collect()
    }

    /// A paste folder that is being removed because its fetch failed.
    pub fn forget_cache(&mut self, folder: &Path) {
        if let Some(t) = self.theirs.as_mut()
            && t.cache.as_deref() == Some(folder)
        {
            t.cache = None;
        }
        if self.retired.as_deref() == Some(folder) {
            self.retired = None;
        }
    }
}

/// Whether another offer may be prepared for `ours`.
pub fn may_prepare(ours: &Ours) -> bool {
    ours.prepares < MAX_PREPARES
}

/// Both permissions the shared clipboard needs.
pub fn allowed(p: Permissions) -> bool {
    p.clipboard && p.file_transfer
}

/// Whether an announcement from the peer is worth putting on the clipboard.
/// Not for an empty one (that takes the earlier one back).
pub fn check_announcement(files: &[FileEntry]) -> Result<(), &'static str> {
    if files.is_empty() {
        return Err("no files");
    }
    if files.len() > MAX_CLIP_FILES {
        return Err("too many files");
    }
    let mut seen = HashSet::new();
    let mut sum = 0u64;
    for f in files {
        if peerdesk_transfer::sanitize_relative(&f.name).is_none() {
            return Err("a file name we would not save");
        }
        // Windows does not tell names apart by case.
        if !seen.insert(f.name.to_lowercase()) {
            return Err("the same name twice");
        }
        sum = sum.checked_add(f.size).ok_or("sizes do not add up")?;
    }
    // A name that is also a folder of another one cannot both be written.
    for f in files {
        let lower = f.name.to_lowercase();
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

/// The same names in the same order with the same sizes.
pub fn same_files(announced: &[FileEntry], offered: &[FileEntry]) -> bool {
    announced == offered
}

/// Whether the peer pasting a cut of ours lets us move the originals away.
/// This deletes on the peer's say-so, so every condition counts: it is the
/// announcement we hold, it was a cut, the peer took the files, and it was
/// not done before.
pub fn may_recycle(ours: Option<&Ours>, seq: u32) -> bool {
    ours.is_some_and(|o| o.seq == seq && o.cut && o.delivered && !o.recycled)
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
            files: Vec::new(),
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

    fn theirs(cache: Option<&str>) -> Theirs {
        Theirs {
            seq: 1,
            cut: false,
            files: Vec::new(),
            cache: cache.map(PathBuf::from),
            pasted_sent: false,
        }
    }

    #[test]
    fn a_paste_folder_survives_one_replacement() {
        let mut retired = None;
        assert_eq!(retire(&mut retired, Some("a".into())), None);
        assert_eq!(retired, Some(PathBuf::from("a")));
        // Nothing fetched for the next one: the retired one stays.
        assert_eq!(retire(&mut retired, None), None);
        assert_eq!(retired, Some(PathBuf::from("a")));
        // The second replacement lets the first one go.
        assert_eq!(retire(&mut retired, Some("b".into())), Some("a".into()));
        assert_eq!(retired, Some(PathBuf::from("b")));
    }

    #[test]
    fn replacing_and_stopping_collect_the_folders() {
        let mut c = ClipState {
            theirs: Some(theirs(Some("a"))),
            ..ClipState::default()
        };
        assert_eq!(c.set_theirs(Some(theirs(Some("b")))), None);
        assert_eq!(c.retired, Some(PathBuf::from("a")));
        assert_eq!(c.set_theirs(Some(theirs(None))), Some(PathBuf::from("a")));
        assert_eq!(c.retired, Some(PathBuf::from("b")));
        // Stopping gives back the retired one and the current one.
        c.theirs = Some(theirs(Some("c")));
        let mut all = c.take_caches();
        all.sort();
        assert_eq!(all, vec![PathBuf::from("b"), PathBuf::from("c")]);
        assert!(c.theirs.is_none() && c.retired.is_none());
    }

    #[test]
    fn a_failed_fetch_forgets_its_folder() {
        let mut c = ClipState {
            theirs: Some(theirs(Some("a"))),
            retired: Some("b".into()),
            ..ClipState::default()
        };
        c.forget_cache(Path::new("a"));
        assert!(c.theirs.as_ref().unwrap().cache.is_none());
        assert_eq!(c.retired, Some(PathBuf::from("b")));
        c.forget_cache(Path::new("b"));
        assert!(c.retired.is_none());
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
