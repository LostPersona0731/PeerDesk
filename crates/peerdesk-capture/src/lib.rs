//! Screen capture.
//!
//! Windows.Graphics.Capture delivers a frame only when the screen changes, so
//! an idle desktop costs (almost) nothing. Frames land in a single "latest"
//! slot: if the encoder is slower than the screen, older frames are simply
//! replaced instead of queueing up and adding latency.

use std::{
    sync::{Condvar, Mutex},
    time::{Duration, Instant},
};

/// A captured frame: tightly packed BGRA, `width * 4` bytes per row.
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
    /// When the frame was captured (local monotonic clock).
    pub captured_at: Instant,
    /// Wall clock capture time in microseconds since UNIX epoch.
    pub captured_unix_us: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonitorInfo {
    pub index: usize,
    pub name: String,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, Copy)]
pub struct CaptureConfig {
    /// 1-based monitor index, as Windows numbers them; 0 = primary.
    pub monitor: usize,
    /// Upper bound on delivered frames per second.
    pub max_fps: u32,
    /// Draw the mouse cursor into the frames.
    pub cursor: bool,
}

impl Default for CaptureConfig {
    fn default() -> Self {
        Self {
            monitor: 0,
            max_fps: 60,
            cursor: true,
        }
    }
}

/// Latest-frame slot shared between the capture thread and a consumer.
#[derive(Default)]
pub struct FrameSlot {
    state: Mutex<SlotState>,
    cond: Condvar,
}

#[derive(Default)]
struct SlotState {
    frame: Option<Frame>,
    /// Buffer returned by the consumer for reuse, avoids a big allocation per frame.
    spare: Option<Vec<u8>>,
    closed: bool,
    /// Frames that were replaced before anyone took them.
    dropped: u64,
}

impl FrameSlot {
    fn put(&self, fill: impl FnOnce(&mut Vec<u8>) -> Option<(u32, u32)>) {
        let mut buf = self.state.lock().unwrap().spare.take().unwrap_or_default();
        let Some((width, height)) = fill(&mut buf) else {
            return;
        };
        let now = Instant::now();
        let frame = Frame {
            width,
            height,
            data: buf,
            captured_at: now,
            captured_unix_us: unix_us(),
        };
        let mut s = self.state.lock().unwrap();
        if let Some(old) = s.frame.replace(frame) {
            s.dropped += 1;
            s.spare = Some(old.data);
        }
        drop(s);
        self.cond.notify_all();
    }

    /// Take the newest frame, waiting up to `timeout`. `None` on timeout or close.
    pub fn take(&self, timeout: Duration) -> Option<Frame> {
        let s = self.state.lock().unwrap();
        let (mut s, _) = self
            .cond
            .wait_timeout_while(s, timeout, |s| s.frame.is_none() && !s.closed)
            .unwrap();
        s.frame.take()
    }

    /// Hand a buffer back so the capture thread can reuse it.
    pub fn recycle(&self, buf: Vec<u8>) {
        let mut s = self.state.lock().unwrap();
        if s.spare.is_none() {
            s.spare = Some(buf);
        }
    }

    pub fn dropped(&self) -> u64 {
        self.state.lock().unwrap().dropped
    }

    pub fn is_closed(&self) -> bool {
        self.state.lock().unwrap().closed
    }

    fn close(&self) {
        self.state.lock().unwrap().closed = true;
        self.cond.notify_all();
    }

    /// Open again for a capture that replaces one that ended.
    #[cfg_attr(not(windows), allow(dead_code))]
    fn reopen(&self) {
        self.state.lock().unwrap().closed = false;
    }
}

pub fn unix_us() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_micros() as u64)
        .unwrap_or(0)
}

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::{Capturer, monitors, primary_index};

#[cfg(not(windows))]
pub fn monitors() -> anyhow::Result<Vec<MonitorInfo>> {
    anyhow::bail!("screen capture is only implemented on Windows for now")
}

#[cfg(not(windows))]
pub fn primary_index() -> Option<usize> {
    None
}

#[cfg(not(windows))]
pub struct Capturer;

#[cfg(not(windows))]
impl Capturer {
    pub fn start(_cfg: CaptureConfig) -> anyhow::Result<(Self, std::sync::Arc<FrameSlot>)> {
        anyhow::bail!("screen capture is only implemented on Windows for now")
    }
    pub fn restart(&mut self, _cfg: CaptureConfig) -> anyhow::Result<()> {
        Ok(())
    }
    pub fn is_present(&self) -> bool {
        true
    }
}
