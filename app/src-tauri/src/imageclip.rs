//! The shared picture clipboard: what each side remembers about copied
//! pictures and the decisions made on what the peer says. Plain data and
//! pure functions; the session code in core.rs does the clipboard and the
//! sending.

use std::{
    collections::hash_map::DefaultHasher,
    hash::Hasher,
    sync::Arc,
    time::{Duration, Instant},
};

use peerdesk_clipboard::{Picture, PictureLimits};
use peerdesk_proto::{MAX_CLIP_IMAGE, MAX_CLIP_IMAGE_PIXELS, MAX_CLIP_IMAGE_SIDE};
use tauri::async_runtime::JoinHandle;

/// Answers for the peer's requests that may run at once: an honest peer asks
/// for one picture at a time.
pub const MAX_ANSWERS: u32 = 2;

/// How long a copied picture waits before it is encoded. Many programs put a
/// picture on the clipboard in two steps (first a promise, then the data),
/// which looks like two copies: the second takes the place of the first
/// while it waits, and one picture is sent.
pub const SETTLE: Duration = Duration::from_millis(100);

/// The notice about a picture too big to share is shown once in this time,
/// for the same reason.
pub const NOTICE_GAP: Duration = Duration::from_secs(3);

/// What may travel between the two computers.
pub fn limits() -> PictureLimits {
    PictureLimits {
        max_png_bytes: MAX_CLIP_IMAGE,
        max_pixels: MAX_CLIP_IMAGE_PIXELS,
        max_side: MAX_CLIP_IMAGE_SIDE,
    }
}

/// The same sizes, but any number of bytes: for our own encoding of a picture
/// that goes on this computer's clipboard and travels nowhere.
pub fn local_limits() -> PictureLimits {
    PictureLimits {
        max_png_bytes: usize::MAX,
        ..limits()
    }
}

/// Tells two encodings of a picture apart; not a security measure.
pub fn fingerprint(bytes: &[u8]) -> u64 {
    let mut h = DefaultHasher::new();
    h.write(bytes);
    h.finish()
}

/// How long moving `len` bytes may take: a fixed part for the connection and
/// a second for every 64 KiB.
pub fn fetch_timeout(len: u32) -> Duration {
    Duration::from_secs(30 + u64::from(len).div_ceil(64 * 1024))
}

/// Whether an announcement from the peer is worth fetching.
pub fn check_announcement(width: u32, height: u32, len: u32) -> Result<(), &'static str> {
    if width == 0 || height == 0 {
        return Err("an empty picture");
    }
    if width > MAX_CLIP_IMAGE_SIDE || height > MAX_CLIP_IMAGE_SIDE {
        return Err("a side is too long");
    }
    if u64::from(width) * u64::from(height) > MAX_CLIP_IMAGE_PIXELS {
        return Err("too many pixels");
    }
    if len == 0 || len as usize > MAX_CLIP_IMAGE {
        return Err("a size we would not take");
    }
    Ok(())
}

/// The picture we announced last, kept for the peer to fetch.
pub struct Outgoing {
    pub seq: u32,
    pub png: Arc<Vec<u8>>,
}

#[derive(Default)]
pub struct ImageState {
    /// Our announcements are numbered; the latest number taken. A bump gives
    /// up an encoding still under way.
    pub last_seq: u32,
    pub outgoing: Option<Outgoing>,
    /// The number of the peer's announcement we act on; the latest wins.
    pub incoming: u64,
    /// Fingerprint of the picture both clipboards hold now: not shared again.
    pub last: Option<u64>,
    /// Requests being answered.
    pub answering: u32,
    /// The picture copied here last, waiting to be encoded. A newer copy
    /// takes its place: copies made in a burst (a held Print Screen key) do
    /// not pile up in memory.
    pending: Option<(u32, Picture)>,
    /// A task is encoding; it goes on with `pending` when it is done.
    encoding: bool,
    /// When the user was last told that a picture is too big.
    told_too_big: Option<Instant>,
    fetch: Option<JoinHandle<()>>,
    answers: Vec<JoinHandle<()>>,
}

impl ImageState {
    /// The number for a picture just copied here.
    pub fn take_seq(&mut self) -> u32 {
        self.last_seq = self.last_seq.wrapping_add(1);
        self.last_seq
    }

    /// A picture was copied here: it waits to be encoded, in place of one
    /// still waiting. True when a task must be started for it; otherwise the
    /// one that is encoding takes it next.
    pub fn copied(&mut self, picture: Picture) -> bool {
        let seq = self.take_seq();
        self.pending = Some((seq, picture));
        !std::mem::replace(&mut self.encoding, true)
    }

    /// The next picture to encode with its number, or `None`: then the task
    /// that asked ends, and the next copy starts a new one.
    pub fn next_copied(&mut self) -> Option<(u32, Picture)> {
        let next = self.pending.take();
        if next.is_none() {
            self.encoding = false;
        }
        next
    }

    /// Whether to tell the user now that the copied picture is too big:
    /// once per copy, however many steps the copy took.
    pub fn tell_too_big(&mut self, now: Instant) -> bool {
        if self
            .told_too_big
            .is_some_and(|told| now.duration_since(told) < NOTICE_GAP)
        {
            return false;
        }
        self.told_too_big = Some(now);
        true
    }

    /// Something else was copied here: what we announced is gone from the
    /// clipboard, and a picture of the peer's still coming is older. Returns
    /// the fetch to abort (outside the lock).
    pub fn local_change(&mut self) -> Option<JoinHandle<()>> {
        self.last_seq = self.last_seq.wrapping_add(1);
        self.pending = None;
        self.outgoing = None;
        self.last = None;
        self.give_up_fetch()
    }

    /// The peer's picture is older than something that arrived. Returns the
    /// fetch to abort.
    pub fn give_up_fetch(&mut self) -> Option<JoinHandle<()>> {
        self.incoming += 1;
        self.fetch.take()
    }

    /// A newer announcement from the peer: its number, and the fetch of the
    /// older one to abort.
    pub fn begin_fetch(&mut self) -> (u64, Option<JoinHandle<()>>) {
        let old = self.give_up_fetch();
        (self.incoming, old)
    }

    pub fn set_fetch(&mut self, n: u64, handle: JoinHandle<()>) {
        if self.incoming == n {
            self.fetch = Some(handle);
        } else {
            handle.abort();
        }
    }

    /// The permission went away or the session is over: forget everything and
    /// return what must be aborted.
    pub fn stop(&mut self) -> Vec<JoinHandle<()>> {
        self.last_seq = self.last_seq.wrapping_add(1);
        self.pending = None;
        self.outgoing = None;
        self.last = None;
        let mut tasks = std::mem::take(&mut self.answers);
        tasks.extend(self.give_up_fetch());
        tasks
    }

    /// Whether the picture numbered `seq`, encoded to `fingerprint`, is still
    /// ours to announce.
    pub fn may_announce(&self, seq: u32, fingerprint: u64) -> bool {
        self.last_seq == seq && self.last != Some(fingerprint)
    }

    /// Whether the fetched picture is still the one to put on the clipboard.
    pub fn may_put(&self, n: u64, fingerprint: u64) -> bool {
        self.incoming == n && self.last != Some(fingerprint)
    }

    /// The bytes to answer a request for `seq` with, if we may.
    pub fn may_answer(&self, seq: u32) -> Option<Arc<Vec<u8>>> {
        let o = self.outgoing.as_ref().filter(|o| o.seq == seq)?;
        (self.answering < MAX_ANSWERS).then(|| o.png.clone())
    }

    /// An answer is under way (counted until `answer_done`).
    pub fn answer_started(&mut self, handle: JoinHandle<()>) {
        self.answers.retain(|h| !h.inner().is_finished());
        self.answering += 1;
        self.answers.push(handle);
    }

    pub fn answer_done(&mut self) {
        self.answering = self.answering.saturating_sub(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn outgoing(seq: u32) -> Option<Outgoing> {
        Some(Outgoing {
            seq,
            png: Arc::new(vec![1, 2, 3]),
        })
    }

    #[test]
    fn local_limits_only_lift_the_byte_limit() {
        let (a, b) = (limits(), local_limits());
        assert_eq!(b.max_png_bytes, usize::MAX);
        assert_eq!((a.max_pixels, a.max_side), (b.max_pixels, b.max_side));
        assert_eq!(a.max_png_bytes, MAX_CLIP_IMAGE);
    }

    #[test]
    fn the_same_bytes_have_the_same_fingerprint() {
        assert_eq!(fingerprint(b"abc"), fingerprint(b"abc"));
        assert_ne!(fingerprint(b"abc"), fingerprint(b"abd"));
    }

    #[test]
    fn the_timeout_grows_with_the_size() {
        assert_eq!(fetch_timeout(0), Duration::from_secs(30));
        assert_eq!(fetch_timeout(1), Duration::from_secs(31));
        assert_eq!(fetch_timeout(64 * 1024), Duration::from_secs(31));
        assert_eq!(fetch_timeout(64 * 1024 + 1), Duration::from_secs(32));
        assert_eq!(
            fetch_timeout(MAX_CLIP_IMAGE as u32),
            Duration::from_secs(30 + 320)
        );
    }

    #[test]
    fn announcements_are_checked() {
        assert!(check_announcement(1, 1, 1).is_ok());
        assert!(check_announcement(MAX_CLIP_IMAGE_SIDE, 2000, MAX_CLIP_IMAGE as u32).is_ok());
        assert!(check_announcement(0, 5, 10).is_err());
        assert!(check_announcement(5, 0, 10).is_err());
        assert!(check_announcement(MAX_CLIP_IMAGE_SIDE + 1, 1, 10).is_err());
        assert!(check_announcement(1, MAX_CLIP_IMAGE_SIDE + 1, 10).is_err());
        // Each side is fine, the area is not.
        assert!(check_announcement(MAX_CLIP_IMAGE_SIDE, MAX_CLIP_IMAGE_SIDE, 10).is_err());
        assert!(check_announcement(10, 10, 0).is_err());
        assert!(check_announcement(10, 10, MAX_CLIP_IMAGE as u32 + 1).is_err());
    }

    #[test]
    fn numbers_only_grow() {
        let mut s = ImageState::default();
        assert_eq!(s.take_seq(), 1);
        assert_eq!(s.take_seq(), 2);
        s.last_seq = u32::MAX;
        assert_eq!(s.take_seq(), 0);
    }

    fn dot(shade: u8) -> Picture {
        Picture::Bgra {
            width: 1,
            height: 1,
            pixels: vec![shade, shade, shade, 255],
        }
    }

    #[test]
    fn copies_in_a_burst_do_not_pile_up() {
        let mut s = ImageState::default();
        // The first copy starts a task; those that follow only wait their turn.
        assert!(s.copied(dot(1)));
        assert!(!s.copied(dot(2)));
        assert!(!s.copied(dot(3)));
        // Only the latest is left, under the latest number.
        assert_eq!(s.next_copied(), Some((3, dot(3))));
        assert!(!s.copied(dot(4)));
        assert_eq!(s.next_copied(), Some((4, dot(4))));
        // Nothing waits: the task ends, and the next copy starts a new one.
        assert_eq!(s.next_copied(), None);
        assert!(s.copied(dot(5)));
        // Something else was copied, or pictures are over: it no longer waits.
        s.local_change();
        assert_eq!(s.next_copied(), None);
        assert!(s.copied(dot(6)));
        s.stop();
        assert_eq!(s.next_copied(), None);
    }

    #[test]
    fn too_big_is_told_once_per_copy() {
        let mut s = ImageState::default();
        let now = Instant::now();
        assert!(s.tell_too_big(now));
        assert!(!s.tell_too_big(now + Duration::from_millis(50)));
        assert!(!s.tell_too_big(now + NOTICE_GAP - Duration::from_millis(1)));
        assert!(s.tell_too_big(now + NOTICE_GAP));
    }

    #[test]
    fn a_local_change_forgets_what_we_announced() {
        let mut s = ImageState::default();
        let seq = s.take_seq();
        s.outgoing = outgoing(seq);
        s.last = Some(7);
        assert!(s.may_announce(seq, 8));
        let before = s.incoming;
        s.local_change();
        assert!(s.outgoing.is_none());
        assert_eq!(s.last, None);
        // The picture under way is older now, and the peer's too.
        assert!(!s.may_announce(seq, 8));
        assert!(s.incoming > before);
    }

    #[test]
    fn a_picture_already_shared_is_not_announced_or_put_again() {
        let mut s = ImageState::default();
        let seq = s.take_seq();
        s.last = Some(5);
        assert!(!s.may_announce(seq, 5));
        assert!(s.may_announce(seq, 6));
        let (n, _) = s.begin_fetch();
        assert!(!s.may_put(n, 5));
        assert!(s.may_put(n, 6));
    }

    #[test]
    fn only_the_latest_announcement_is_put() {
        let mut s = ImageState::default();
        let (first, _) = s.begin_fetch();
        let (second, _) = s.begin_fetch();
        assert!(second > first);
        assert!(!s.may_put(first, 1));
        assert!(s.may_put(second, 1));
        s.give_up_fetch();
        assert!(!s.may_put(second, 1));
    }

    #[test]
    fn requests_are_answered_for_the_current_picture_only() {
        let mut s = ImageState::default();
        assert!(s.may_answer(1).is_none());
        s.outgoing = outgoing(3);
        assert!(s.may_answer(2).is_none());
        assert_eq!(s.may_answer(3).as_deref(), Some(&vec![1, 2, 3]));
        s.answering = MAX_ANSWERS - 1;
        assert!(s.may_answer(3).is_some());
        s.answering = MAX_ANSWERS;
        assert!(s.may_answer(3).is_none());
        s.answer_done();
        assert!(s.may_answer(3).is_some());
        s.answering = 0;
        s.answer_done();
        assert_eq!(s.answering, 0);
    }

    #[test]
    fn stopping_forgets_everything() {
        let mut s = ImageState::default();
        let seq = s.take_seq();
        s.outgoing = outgoing(seq);
        s.last = Some(1);
        let (n, _) = s.begin_fetch();
        assert!(s.stop().is_empty());
        assert!(s.outgoing.is_none());
        assert_eq!(s.last, None);
        assert!(!s.may_announce(seq, 2));
        assert!(!s.may_put(n, 2));
    }
}
