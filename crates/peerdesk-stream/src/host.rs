use std::{
    collections::VecDeque,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use anyhow::Result;
use peerdesk_capture::{CaptureConfig, Capturer, FrameSlot, MonitorInfo};
use peerdesk_codec::{
    Encoder, EncoderConfig, OpenH264Encoder, Scaler, default_bitrate_kbps, fit_within,
};
use peerdesk_net::Session;
use peerdesk_proto::EncoderPreference;
use peerdesk_proto::{ControlMessage, HostStats, ScreenInfo, ScreenRequest, VideoFrameHeader};
use tokio::sync::mpsc;

use crate::{in_flight_limit, rate::RateController};

/// Highest bitrate a viewer may ask for (kbit/s).
const MAX_BITRATE_KBPS: u32 = 100_000;
/// Key-frame requests closer together than this are dropped.
const KEYFRAME_MIN_GAP: std::time::Duration = std::time::Duration::from_millis(500);

#[derive(Default)]
struct Flow {
    sent: u64,
    acked: u64,
    /// Frames not yet acknowledged: (seq, handed to network at, bytes, keyframe).
    pending: VecDeque<(u64, Instant, usize, bool)>,
    /// Created with the encoder; `None` while the bitrate is fixed.
    rate: Option<RateController>,
}

/// Spaces out key frames made for a viewer's request.
#[derive(Default)]
struct KeyframeGap {
    last: Option<Instant>,
}

impl KeyframeGap {
    /// `true` (and the time is noted) when a key frame may be made now.
    fn due(&mut self, now: Instant) -> bool {
        if self
            .last
            .is_some_and(|t| now.duration_since(t) < KEYFRAME_MIN_GAP)
        {
            return false;
        }
        self.last = Some(now);
        true
    }
}

impl Flow {
    /// Record an acknowledgement. Frame numbers start at 1 and `sent` is the
    /// number of the last frame handed out, so anything above it was never
    /// sent: a viewer could otherwise acknowledge `u64::MAX` and switch the
    /// in-flight limit off. Returns `false` (and changes nothing) for those.
    fn acknowledge(&mut self, seq: u64) -> bool {
        if seq > self.sent {
            return false;
        }
        self.acked = self.acked.max(seq);
        true
    }
}

struct Shared {
    flow: Mutex<Flow>,
    flow_cond: Condvar,
    stop: AtomicBool,
    keyframe: AtomicBool,
    /// A viewer asked for a key frame. Served by the encoder once
    /// [`KEYFRAME_MIN_GAP`] has passed since the last such one.
    keyframe_asked: AtomicBool,
    /// Bitrate the adaptive controller wants; the encoder thread applies it.
    target_kbps: AtomicU32,
    /// The running capture; the encoder thread moves it to another monitor
    /// when the shared one goes away.
    capture: Mutex<Capture>,
    /// The monitor shared now, as in [`ScreenRequest::monitor`] (0 = main
    /// screen). Shared with whoever maps remote input onto it.
    monitor: Arc<AtomicU32>,
}

struct Capture {
    capturer: Option<Capturer>,
    cfg: CaptureConfig,
}

/// A running screen share. Stops when dropped.
pub struct ScreenHost {
    shared: Arc<Shared>,
    encoder_thread: Option<thread::JoinHandle<()>>,
    sender_task: tokio::task::JoinHandle<()>,
    audio: Option<crate::audio::AudioHost>,
    stats_task: tokio::task::JoinHandle<()>,
}

impl ScreenHost {
    /// Start capturing and streaming to `session`. `cursor`: draw this
    /// machine's mouse pointer into the picture. Off while the viewer controls
    /// the mouse, so it sees only its own pointer instead of two. `monitor`
    /// is set to the monitor shared, now and whenever that changes (the
    /// shared one went away: the main screen is shared instead).
    pub fn start(
        session: Arc<Session>,
        req: ScreenRequest,
        cursor: bool,
        monitor: Arc<AtomicU32>,
    ) -> Result<Self> {
        let capture = CaptureConfig {
            monitor: req.monitor as usize,
            max_fps: u32::from(req.max_fps.clamp(1, 240)),
            cursor,
        };
        let (capturer, slot) = Capturer::start(capture)?;
        monitor.store(req.monitor, Ordering::Relaxed);
        let shared = Arc::new(Shared {
            flow: Mutex::new(Flow::default()),
            flow_cond: Condvar::new(),
            stop: AtomicBool::new(false),
            keyframe: AtomicBool::new(false),
            keyframe_asked: AtomicBool::new(false),
            target_kbps: AtomicU32::new(0),
            capture: Mutex::new(Capture {
                capturer: Some(capturer),
                cfg: capture,
            }),
            monitor,
        });

        // Encoder thread -> async sender. Small buffer: flow control lives in `Flow`.
        let (tx, mut rx) = mpsc::channel::<Outgoing>(4);

        // Once a second: what this machine spends on the share.
        let stats_task = tokio::spawn({
            let (session, shared) = (session.clone(), shared.clone());
            async move {
                let mut usage = crate::usage::Usage::new();
                let mut tick = tokio::time::interval(Duration::from_secs(1));
                tick.tick().await;
                loop {
                    tick.tick().await;
                    let (cpu_percent, memory_mb) = usage.sample();
                    let stats = HostStats {
                        cpu_percent,
                        memory_mb,
                        target_kbps: shared.target_kbps.load(Ordering::Relaxed),
                    };
                    if session
                        .send(&ControlMessage::HostStats(stats))
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
            }
        });

        let sender_task = tokio::spawn({
            let session = session.clone();
            async move {
                while let Some(out) = rx.recv().await {
                    let res = match out {
                        Outgoing::Info(info) => {
                            session.send(&ControlMessage::ScreenStarted(info)).await
                        }
                        Outgoing::Frame { bytes } => session.send_uni(&bytes).await,
                        Outgoing::Stopped(reason) => {
                            session
                                .send(&ControlMessage::ScreenStopped { reason })
                                .await
                        }
                    };
                    if let Err(e) = res {
                        tracing::debug!("screen sender stopped: {e:#}");
                        break;
                    }
                }
            }
        });

        // Audio is best effort: no output device must not stop the video.
        // Captured whenever asked for; only sent while the audio permission is on,
        // so the host can switch it on and off during the session.
        let audio = if req.audio {
            match crate::audio::AudioHost::start(session.clone()) {
                Ok(a) => Some(a),
                Err(e) => {
                    tracing::warn!("system audio unavailable: {e:#}");
                    None
                }
            }
        } else {
            None
        };
        let audio_on = audio.is_some();

        let encoder_thread = thread::Builder::new()
            .name("peerdesk-encoder".into())
            .spawn({
                let shared = shared.clone();
                move || {
                    if let Err(e) = encode_loop(&shared, &slot, req, audio_on, &tx) {
                        tracing::warn!("screen encoder stopped: {e:#}");
                        let reason = peerdesk_proto::stop_reason::FAILED.into();
                        let _ = tx.blocking_send(Outgoing::Stopped(reason));
                    }
                }
            })?;

        Ok(Self {
            shared,
            encoder_thread: Some(encoder_thread),
            sender_task,
            audio,
            stats_task,
        })
    }

    /// Viewer acknowledged frame `seq`.
    pub fn on_ack(&self, seq: u64) {
        let now = Instant::now();
        let mut flow = self.shared.flow.lock().unwrap();
        if !flow.acknowledge(seq) {
            return;
        }
        while flow.pending.front().is_some_and(|p| p.0 <= seq) {
            let (_, sent_at, bytes, keyframe) = flow.pending.pop_front().expect("checked");
            if let Some(rate) = flow.rate.as_mut()
                && let Some(kbps) = rate.on_ack(now, now - sent_at, bytes, keyframe)
            {
                tracing::debug!("adaptive bitrate: {kbps} kbit/s");
                self.shared.target_kbps.store(kbps, Ordering::Relaxed);
            }
        }
        drop(flow);
        self.shared.flow_cond.notify_all();
    }

    /// Show or hide this machine's mouse pointer in the stream.
    pub fn set_cursor(&mut self, cursor: bool) -> Result<()> {
        let mut cap = self.shared.capture.lock().unwrap();
        if cap.cfg.cursor == cursor {
            return Ok(());
        }
        cap.cfg.cursor = cursor;
        let cfg = cap.cfg;
        match cap.capturer.as_mut() {
            Some(c) => c.restart(cfg),
            None => Ok(()),
        }
    }

    pub fn request_keyframe(&self) {
        self.shared.keyframe_asked.store(true, Ordering::Relaxed);
    }

    pub fn stop(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        self.shared.flow_cond.notify_all();
        self.audio.take();
        let capturer = self.shared.capture.lock().unwrap().capturer.take();
        if let Some(c) = capturer {
            c.stop();
        }
        if let Some(t) = self.encoder_thread.take() {
            let _ = t.join();
        }
        self.sender_task.abort();
        self.stats_task.abort();
    }
}

impl Drop for ScreenHost {
    fn drop(&mut self) {
        self.shutdown();
    }
}

enum Outgoing {
    Info(ScreenInfo),
    Frame { bytes: Vec<u8> },
    Stopped(String),
}

/// How often the monitors are looked at while sharing.
const WATCH_EVERY: Duration = Duration::from_secs(2);

/// How long sharing waits for a monitor to share, after the shared one went
/// away and none could be taken instead (every screen off, say).
const LOST_FOR: Duration = Duration::from_secs(60);

/// Keeps an eye on the monitors while sharing.
struct Watch {
    checked: Instant,
    /// The monitors the viewer was last told about.
    told: Vec<MonitorInfo>,
    /// Since when no monitor could be shared.
    lost: Option<Instant>,
}

impl Watch {
    fn new() -> Self {
        Self {
            checked: Instant::now(),
            told: peerdesk_capture::monitors().unwrap_or_default(),
            lost: None,
        }
    }

    /// Look at the monitors when it is time (at once when the capture
    /// ended). The shared one went away: share the main screen instead.
    /// True when the viewer should hear about the monitors again.
    fn check(&mut self, shared: &Shared, slot: &FrameSlot) -> Result<bool> {
        let ended = slot.is_closed();
        if !ended && self.checked.elapsed() < WATCH_EVERY {
            return Ok(false);
        }
        if ended && self.lost.is_some() && self.checked.elapsed() < Duration::from_millis(500) {
            // Waiting for a monitor: don't spin.
            thread::sleep(Duration::from_millis(200));
            return Ok(false);
        }
        self.checked = Instant::now();
        let mut tell = false;
        let mut cap = shared.capture.lock().unwrap();
        let cfg = cap.cfg;
        let Some(capturer) = cap.capturer.as_mut() else {
            return Ok(false); // stopping
        };
        let gone = !capturer.is_present();
        if ended || gone {
            // Still there (the capture ended for another reason): the same
            // monitor again. Gone: the main screen.
            let next = CaptureConfig {
                monitor: if gone { 0 } else { cfg.monitor },
                ..cfg
            };
            match capturer.restart(next) {
                Ok(()) => {
                    tracing::info!(
                        "shared monitor {}; now sharing monitor {}",
                        if gone { "went away" } else { "stopped" },
                        next.monitor
                    );
                    cap.cfg = next;
                    shared.monitor.store(next.monitor as u32, Ordering::Relaxed);
                    shared.keyframe.store(true, Ordering::Relaxed);
                    self.lost = None;
                    tell = true;
                }
                Err(e) => {
                    let since = *self.lost.get_or_insert_with(Instant::now);
                    tracing::debug!("no monitor to share yet: {e:#}");
                    if since.elapsed() > LOST_FOR {
                        anyhow::bail!("screen capture ended, no monitor to share: {e:#}");
                    }
                }
            }
        }
        drop(cap);
        let now = peerdesk_capture::monitors().unwrap_or_default();
        if now != self.told {
            self.told = now;
            tell = true;
        }
        Ok(tell)
    }
}

/// The monitors, as the viewer is told about them.
fn monitor_list() -> Vec<peerdesk_proto::MonitorDesc> {
    peerdesk_capture::monitors()
        .unwrap_or_default()
        .into_iter()
        .map(|m| peerdesk_proto::MonitorDesc {
            index: m.index as u32,
            name: m.name,
            width: m.width,
            height: m.height,
        })
        .collect()
}

fn encode_loop(
    shared: &Shared,
    slot: &FrameSlot,
    req: ScreenRequest,
    audio: bool,
    tx: &mpsc::Sender<Outgoing>,
) -> Result<()> {
    let mut encoder: Option<Box<dyn Encoder>> = None;
    let mut info: Option<ScreenInfo> = None;
    let mut watch = Watch::new();
    let mut kf_gap = KeyframeGap::default();
    let mut tell = false;
    let mut scaler = Scaler::new();
    let started = Instant::now();
    let threads = thread::available_parallelism()
        .map(|n| (n.get() / 2).clamp(2, 4) as u16)
        .unwrap_or(2);

    let fps = u32::from(req.max_fps.clamp(1, 240));
    loop {
        // Wait until the viewer has room for another frame.
        {
            let flow = shared.flow.lock().unwrap();
            let _flow = shared
                .flow_cond
                .wait_while(flow, |f| {
                    let limit = in_flight_limit(f.rate.as_ref().and_then(|r| r.base_delay()), fps);
                    f.sent.saturating_sub(f.acked) >= limit && !shared.stop.load(Ordering::Relaxed)
                })
                .unwrap();
        }
        if shared.stop.load(Ordering::Relaxed) {
            return Ok(());
        }

        tell |= watch.check(shared, slot)?;
        let Some(frame) = slot.take(Duration::from_millis(200)) else {
            continue;
        };

        let (w, h) = fit_within(frame.width, frame.height, req.max_width, req.max_height);
        let reconfigure = encoder
            .as_ref()
            .is_none_or(|e| (e.config().width, e.config().height) != (w, h));
        if reconfigure {
            let bitrate_kbps = if req.bitrate_kbps == 0 {
                default_bitrate_kbps(w, h, fps)
            } else {
                req.bitrate_kbps.min(MAX_BITRATE_KBPS)
            };
            let cfg = EncoderConfig {
                width: w,
                height: h,
                fps,
                bitrate_kbps,
                threads,
                high_profile: req.high_profile,
            };
            // Drop the old encoder first: a GPU encoder session is a limited resource.
            drop(encoder.take());
            let (enc, encoder_name) = create_encoder(req.encoder, cfg)?;
            encoder = Some(enc);
            info = Some(ScreenInfo {
                width: w,
                height: h,
                source_width: frame.width,
                source_height: frame.height,
                max_fps: req.max_fps,
                bitrate_kbps,
                encoder: encoder_name,
                audio,
                monitor: 0,
                monitors: Vec::new(),
            });
            {
                let mut flow = shared.flow.lock().unwrap();
                flow.rate = Some(RateController::new(bitrate_kbps));
            }
            shared.target_kbps.store(bitrate_kbps, Ordering::Relaxed);
            tell = true;
        }
        let enc = encoder.as_mut().expect("encoder configured above");
        if std::mem::take(&mut tell)
            && let Some(info) = &info
        {
            let _ = tx.blocking_send(Outgoing::Info(ScreenInfo {
                source_width: frame.width,
                source_height: frame.height,
                monitor: shared.monitor.load(Ordering::Relaxed),
                monitors: monitor_list(),
                ..info.clone()
            }));
        }
        // The host's own request is served at once; a viewer's waits out the gap.
        let viewer_due =
            shared.keyframe_asked.load(Ordering::Relaxed) && kf_gap.due(Instant::now());
        if viewer_due {
            shared.keyframe_asked.store(false, Ordering::Relaxed);
        }
        if shared.keyframe.swap(false, Ordering::Relaxed) || viewer_due {
            enc.request_keyframe();
        }
        let target = shared.target_kbps.load(Ordering::Relaxed);
        if target != 0 && target != enc.config().bitrate_kbps {
            enc.set_bitrate(target)?;
        }

        let t0 = Instant::now();
        let scaled = scaler.scale(&frame.data, frame.width, frame.height, w, h)?;
        let encoded = enc.encode(scaled, started.elapsed().as_millis() as u64)?;
        let encode_us = t0.elapsed().as_micros() as u32;
        let host_latency_us = frame.captured_at.elapsed().as_micros() as u32;
        let captured_unix_us = frame.captured_unix_us;
        slot.recycle(frame.data);

        let Some(encoded) = encoded else {
            continue;
        };
        let seq = {
            let mut flow = shared.flow.lock().unwrap();
            flow.sent += 1;
            let seq = flow.sent;
            flow.pending
                .push_back((seq, Instant::now(), encoded.data.len(), encoded.keyframe));
            seq
        };
        let header = VideoFrameHeader {
            seq,
            keyframe: encoded.keyframe,
            width: w,
            height: h,
            captured_unix_us,
            host_latency_us,
            encode_us,
        };
        let bytes = header.encode_with(&encoded.data)?;
        if tx.blocking_send(Outgoing::Frame { bytes }).is_err() {
            return Ok(()); // session gone
        }
    }
}

/// GPU encoder if asked for and available, otherwise openh264.
fn create_encoder(
    pref: EncoderPreference,
    cfg: EncoderConfig,
) -> Result<(Box<dyn Encoder>, String)> {
    #[cfg(windows)]
    if pref == EncoderPreference::Gpu {
        match peerdesk_codec::MfEncoder::new(cfg) {
            Ok(enc) => {
                let name = enc.name().to_owned();
                return Ok((Box::new(enc), name));
            }
            Err(e) => tracing::warn!("GPU encoder unavailable, using CPU: {e:#}"),
        }
    }
    #[cfg(not(windows))]
    let _ = pref;
    Ok((
        Box::new(OpenH264Encoder::new(cfg)?),
        "openh264 (CPU)".to_owned(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn acks_for_unsent_frames_are_ignored() {
        let mut flow = Flow {
            sent: 3,
            ..Default::default()
        };
        assert!(!flow.acknowledge(u64::MAX));
        assert!(!flow.acknowledge(4));
        assert_eq!(flow.acked, 0);
        assert!(flow.acknowledge(3));
        assert_eq!(flow.acked, 3);
        // An older acknowledgement never moves the counter back.
        assert!(flow.acknowledge(1));
        assert_eq!(flow.acked, 3);
    }

    #[test]
    fn keyframe_requests_wait_for_the_gap() {
        let mut gap = KeyframeGap::default();
        let t = Instant::now();
        assert!(gap.due(t));
        assert!(!gap.due(t + KEYFRAME_MIN_GAP / 2));
        assert!(gap.due(t + KEYFRAME_MIN_GAP));
    }
}
