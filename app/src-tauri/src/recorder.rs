//! Screenshots and recordings of the remote screen: the files, and the thread
//! that writes a recording (peerdesk_codec::mp4). Who may record is settled in
//! core.rs, between the two sides.

use std::{
    io::Write as _,
    path::{Path, PathBuf},
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, SyncSender, TrySendError, sync_channel},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

use anyhow::{Context, Result};

/// How long the person sharing has to answer; no answer is a no.
pub const ASK_TIMEOUT: Duration = Duration::from_secs(60);
/// The viewer gives up a little later: the other side may be an older version
/// that does not know the question.
pub const ANSWER_TIMEOUT: Duration = Duration::from_secs(70);
/// How long the bar says that a screenshot was taken.
pub const NOTICE: Duration = Duration::from_secs(8);
/// After a no, asking again this soon is turned down unasked.
pub const ASK_PAUSE: Duration = Duration::from_secs(5);

/// Viewer: our recording.
#[derive(Default)]
pub enum Recording {
    #[default]
    Off,
    /// Waiting for the other side's answer to this request.
    Asking(u32),
    On(u32, Recorder),
}

/// Host: the viewer's recording of our screen.
#[derive(Default)]
pub struct PeerRecording {
    pub state: PeerState,
    /// The person here is being asked about this screenshot.
    pub shot: Option<u32>,
    /// The last no, to either.
    pub refused: Option<Instant>,
    /// Until when the bar says that a screenshot was taken.
    pub notice: Option<Instant>,
}

impl PeerRecording {
    /// Turn a request down without asking: one question at a time, and none
    /// right after a no.
    pub fn busy(&self) -> bool {
        self.shot.is_some()
            || matches!(self.state, PeerState::Asked(_))
            || self.refused.is_some_and(|at| at.elapsed() < ASK_PAUSE)
    }
}

/// Viewer: our screenshot.
#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub enum Shot {
    #[default]
    None,
    /// Waiting for the other side's answer to this request.
    Asking(u32),
    /// One picture may be saved.
    Allowed,
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub enum PeerState {
    #[default]
    Off,
    /// The person here is being asked about this request.
    Asked(u32),
    On(u32),
}

/// Waiting for the disk; about ten seconds of video and sound.
const QUEUE: usize = 1500;

enum Item {
    Video {
        data: Vec<u8>,
        key: bool,
        size: (u32, u32),
        captured_us: u64,
        arrived: Instant,
    },
    Audio {
        pcm: Vec<i16>,
        captured_us: u64,
        arrived: Instant,
    },
    Stop,
}

/// A running recording. [`Self::stop`] or dropping it closes the file.
pub struct Recorder {
    tx: SyncSender<Item>,
    /// Frames were left out (or none came yet): go on from a keyframe.
    need_key: AtomicBool,
}

/// Threads still writing (see [`settle`]).
static WRITERS: Mutex<Vec<JoinHandle<()>>> = Mutex::new(Vec::new());

impl Recorder {
    /// `done` gets the files written, and what went wrong if anything did.
    pub fn start(
        dir: PathBuf,
        audio: bool,
        done: impl FnOnce(Vec<PathBuf>, Option<anyhow::Error>) + Send + 'static,
    ) -> Result<Self> {
        std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
        let (tx, rx) = sync_channel(QUEUE);
        let writer = std::thread::Builder::new()
            .name("recording".into())
            .spawn(move || {
                let mut files = Vec::new();
                let res = write(&dir, audio, &rx, &mut files);
                done(files, res.err());
            })?;
        let mut writers = WRITERS.lock().unwrap();
        writers.retain(|w| !w.is_finished());
        writers.push(writer);
        Ok(Self {
            tx,
            need_key: AtomicBool::new(true),
        })
    }

    /// Returns whether a keyframe must be asked for: the disk is behind and
    /// frames were left out.
    pub fn video(&self, data: &[u8], key: bool, size: (u32, u32), captured_us: u64) -> bool {
        if !key && self.need_key.load(Ordering::Relaxed) {
            return false;
        }
        let item = Item::Video {
            data: data.to_vec(),
            key,
            size,
            captured_us,
            arrived: Instant::now(),
        };
        let full = matches!(self.tx.try_send(item), Err(TrySendError::Full(_)));
        self.need_key.store(full, Ordering::Relaxed);
        full
    }

    pub fn audio(&self, pcm: &[i16], captured_us: u64) {
        // Left out when the disk is behind: the writer fills in silence.
        let _ = self.tx.try_send(Item::Audio {
            pcm: pcm.to_vec(),
            captured_us,
            arrived: Instant::now(),
        });
    }

    /// End the recording; the file is closed in the background.
    pub fn stop(self) {
        // If the queue is full, dropping the sender ends it as well.
        let _ = self.tx.try_send(Item::Stop);
    }
}

/// Wait until the recordings that were stopped are closed (quitting).
pub async fn settle() {
    let writers = std::mem::take(&mut *WRITERS.lock().unwrap());
    let _ = tauri::async_runtime::spawn_blocking(move || {
        for w in writers {
            let _ = w.join();
        }
    })
    .await;
}

/// Puts capture times (the other side's clock) on the recording's timeline,
/// in microseconds from its start. Sound and video share it, so they stay
/// together; a clock that jumps is brought back to the time of arrival.
#[derive(Default)]
struct Timeline {
    /// Capture time minus timeline time.
    offset: Option<i128>,
}

impl Timeline {
    const TOLERANCE_US: i128 = 3_000_000;

    fn place(&mut self, captured_us: u64, arrived_us: u64) -> u64 {
        let (captured, arrived) = (i128::from(captured_us), i128::from(arrived_us));
        let offset = *self.offset.get_or_insert(captured - arrived);
        let at = captured - offset;
        if (at - arrived).abs() > Self::TOLERANCE_US {
            self.offset = Some(captured - arrived);
            return arrived_us;
        }
        u64::try_from(at).unwrap_or(0)
    }
}

/// What to do with a sound packet that belongs at `at`, when the sound
/// written so far ends at `end` (both in samples): the silence to put before
/// it, or `None` to leave it out.
fn gap(at: u64, end: u64) -> Option<u64> {
    /// 60 ms: less is jitter.
    const SLACK: u64 = 48 * 60;
    if end > at + SLACK {
        None
    } else if at > end + SLACK {
        Some(at - end)
    } else {
        Some(0)
    }
}

#[cfg(windows)]
use file::write;

#[cfg(not(windows))]
fn write(_: &Path, _: bool, _: &Receiver<Item>, _: &mut Vec<PathBuf>) -> Result<()> {
    anyhow::bail!("recording is only available on Windows")
}

#[cfg(windows)]
mod file {
    use peerdesk_codec::mp4::{Mp4Writer, SAMPLE_RATE, sequence_header};

    use super::*;

    /// Samples (per channel) up to `us`.
    fn samples(us: u64) -> u64 {
        us * u64::from(SAMPLE_RATE) / 1_000_000
    }

    struct File {
        out: Mp4Writer,
        size: (u32, u32),
        /// Where it starts on the timeline.
        origin: u64,
        /// The last frame, written once it is known how long it stays.
        pending: Option<(Vec<u8>, bool, u64)>,
        /// Sound written so far, in samples per channel.
        sound: u64,
    }

    impl File {
        fn video(&mut self, data: Vec<u8>, key: bool, at: u64) -> Result<()> {
            let mut at = at.saturating_sub(self.origin);
            if let Some((data, key, from)) = self.pending.take() {
                at = at.max(from + 1);
                self.out.video(&data, key, from, at - from)?;
            }
            self.pending = Some((data, key, at));
            // Nothing playing over there: the sound track must not fall far
            // behind the video.
            self.silence(samples(at.saturating_sub(1_000_000)))
        }

        fn audio(&mut self, pcm: &[i16], at: u64) -> Result<()> {
            let Some(at) = at.checked_sub(self.origin) else {
                return Ok(());
            };
            let Some(missing) = gap(samples(at), self.sound) else {
                return Ok(());
            };
            self.silence(self.sound + missing)?;
            self.sound(pcm)
        }

        fn sound(&mut self, pcm: &[i16]) -> Result<()> {
            let at = self.sound * 1_000_000 / u64::from(SAMPLE_RATE);
            self.sound += pcm.len() as u64 / 2;
            self.out.audio(pcm, at)
        }

        /// Silence up to `until` (samples).
        fn silence(&mut self, until: u64) -> Result<()> {
            if !self.out.has_audio() {
                return Ok(());
            }
            while self.sound < until {
                let n = (until - self.sound).min(u64::from(SAMPLE_RATE) / 10);
                self.sound(&vec![0; n as usize * 2])?;
            }
            Ok(())
        }

        fn close(mut self, at: u64) -> Result<()> {
            let mut end = at.saturating_sub(self.origin);
            if let Some((data, key, from)) = self.pending.take() {
                end = end.max(from + 16_000);
                self.out.video(&data, key, from, end - from)?;
            }
            self.silence(samples(end))?;
            self.out.finish()
        }
    }

    /// Write what comes until told to stop. The picture changing size (another
    /// monitor, say) starts a new file: one MP4 track has one size.
    pub fn write(
        dir: &Path,
        audio: bool,
        rx: &Receiver<Item>,
        files: &mut Vec<PathBuf>,
    ) -> Result<()> {
        let started = Instant::now();
        let us = |t: Instant| t.saturating_duration_since(started).as_micros() as u64;
        let mut time = Timeline::default();
        let mut file: Option<File> = None;
        let mut res = Ok(());
        // The sender dropped counts as a stop.
        while let Ok(item) = rx.recv() {
            res = match item {
                Item::Stop => break,
                Item::Audio {
                    pcm,
                    captured_us,
                    arrived,
                } => match &mut file {
                    Some(f) => f.audio(&pcm, time.place(captured_us, us(arrived))),
                    None => Ok(()),
                },
                Item::Video {
                    data,
                    key,
                    size,
                    captured_us,
                    arrived,
                } => {
                    let at = time.place(captured_us, us(arrived));
                    (|| {
                        if key && file.as_ref().is_some_and(|f| f.size != size) {
                            file.take().expect("just seen").close(at)?;
                        }
                        if file.is_none() {
                            let header = sequence_header(&data);
                            if !key || header.is_empty() {
                                return Ok(());
                            }
                            let path = free_path(dir, "mp4");
                            let out = Mp4Writer::create(&path, size.0, size.1, &header, audio)?;
                            tracing::info!(
                                "recording {}x{}, sound: {}",
                                size.0,
                                size.1,
                                out.has_audio()
                            );
                            files.push(path);
                            file = Some(File {
                                out,
                                size,
                                origin: at,
                                pending: None,
                                sound: 0,
                            });
                        }
                        file.as_mut().expect("opened above").video(data, key, at)
                    })()
                }
            };
            if res.is_err() {
                break;
            }
        }
        // After an error too: what was written so far may still be saved.
        let closed = file.map_or(Ok(()), |f| f.close(us(Instant::now())));
        res.and(closed)
    }
}

/// Save a picture (PNG) of the screen; returns the file.
pub fn save_screenshot(dir: &Path, png: &[u8]) -> Result<PathBuf> {
    anyhow::ensure!(png.starts_with(b"\x89PNG\r\n\x1a\n"), "not a picture");
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let path = free_path(dir, "png");
    // Never over a file that is there.
    let mut f =
        std::fs::File::create_new(&path).with_context(|| format!("creating {}", path.display()))?;
    f.write_all(png)?;
    Ok(path)
}

/// `PeerDesk 2026-12-16 14.32.05.png`, or with ` (2)` and so on if taken.
fn free_path(dir: &Path, ext: &str) -> PathBuf {
    free_name(dir, &format!("PeerDesk {}", local_time()), ext)
}

fn free_name(dir: &Path, stem: &str, ext: &str) -> PathBuf {
    let first = dir.join(format!("{stem}.{ext}"));
    if !first.exists() {
        return first;
    }
    (2..)
        .map(|n| dir.join(format!("{stem} ({n}).{ext}")))
        .find(|p| !p.exists())
        .expect("some number is free")
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn local_time() -> String {
    // SAFETY: no arguments, returns a plain struct.
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    format!(
        "{:04}-{:02}-{:02} {:02}.{:02}.{:02}",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond
    )
}

#[cfg(not(windows))]
fn local_time() -> String {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_jumps_do_not_stretch_the_recording() {
        let mut t = Timeline::default();
        assert_eq!(t.place(5_000_000_000, 100), 100);
        // Arrived late, captured 16 ms after the first.
        assert_eq!(t.place(5_000_016_000, 90_000), 16_100);
        // Older than the first: not before the start.
        assert_eq!(t.place(4_999_999_000, 95_000), 0);
        // An hour off: the time of arrival counts from here on.
        assert_eq!(t.place(8_600_000_000, 200_000), 200_000);
        assert_eq!(t.place(8_600_010_000, 230_000), 210_000);
        assert_eq!(t.place(0, 240_000), 240_000);
        assert_eq!(t.place(u64::MAX, 250_000), 250_000);
    }

    #[test]
    fn sound_is_kept_in_step() {
        assert_eq!(gap(1000, 1000), Some(0));
        assert_eq!(gap(3000, 1000), Some(0));
        assert_eq!(gap(48_000, 0), Some(48_000));
        assert_eq!(gap(1000, 3000), Some(0));
        assert_eq!(gap(0, 4800), None);
    }

    #[test]
    fn names_are_never_reused() {
        let dir = std::env::temp_dir().join(format!("peerdesk-names-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for want in ["a.png", "a (2).png", "a (3).png"] {
            let p = free_name(&dir, "a", "png");
            assert_eq!(p, dir.join(want));
            std::fs::write(p, b"x").unwrap();
        }
        assert!(save_screenshot(&dir, b"text").is_err());
        let saved = save_screenshot(&dir, b"\x89PNG\r\n\x1a\nrest").unwrap();
        assert!(saved.exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Frames before the first keyframe are left out, sound has gaps, and the
    /// picture changes size once.
    #[cfg(windows)]
    #[test]
    fn a_new_size_starts_a_new_file() {
        use peerdesk_codec::{Encoder as _, EncoderConfig, OpenH264Encoder};
        let dir = std::env::temp_dir().join(format!("peerdesk-rec-{}", std::process::id()));
        let (tx, rx) = std::sync::mpsc::channel();
        let rec = Recorder::start(dir.clone(), true, move |files, e| {
            let _ = tx.send((files, e));
        })
        .unwrap();
        assert!(!rec.video(b"left out", false, (320, 240), 0));
        let mut at = 1_000_000;
        for (w, h) in [(320u32, 240u32), (160, 120)] {
            let mut enc = OpenH264Encoder::new(EncoderConfig {
                width: w,
                height: h,
                fps: 30,
                bitrate_kbps: 500,
                threads: 1,
                high_profile: false,
            })
            .unwrap();
            for i in 0..20u64 {
                let bgra = vec![(i * 10) as u8; (w * h * 4) as usize];
                let f = enc.encode(&bgra, i * 33).unwrap().unwrap();
                assert!(!rec.video(&f.data, f.keyframe, (w, h), at));
                if i > 10 {
                    rec.audio(&[500; 960], at);
                }
                at += 33_000;
            }
        }
        rec.stop();
        let (files, e) = rx.recv_timeout(Duration::from_secs(20)).unwrap();
        assert!(e.is_none(), "{e:?}");
        assert_eq!(files.len(), 2);
        for f in &files {
            let data = std::fs::read(f).unwrap();
            // The index is only there once the file was closed properly.
            assert!(data.windows(4).any(|w| w == b"moov"));
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
