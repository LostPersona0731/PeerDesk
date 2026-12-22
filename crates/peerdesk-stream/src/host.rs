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
use peerdesk_capture::{CaptureConfig, Capturer, Frame, FrameSlot, find_monitor};
use peerdesk_codec::{
    Encoder, EncoderConfig, OpenH264Encoder, Scaler, default_bitrate_kbps, fit_within,
};
use peerdesk_net::Session;
use peerdesk_proto::EncoderPreference;
use peerdesk_proto::{ControlMessage, HostStats, ScreenInfo, ScreenRequest, VideoFrameHeader};
use tokio::sync::mpsc;

use crate::{in_flight_limit, rate::RateController};

pub use peerdesk_capture::{MonitorInfo, monitors};

/// In place of a monitor index: none is shared now, so remote input has
/// nowhere to go.
pub const NO_MONITOR: u32 = u32::MAX;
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
    /// `true` when a key frame may be made now.
    fn ready(&self, now: Instant) -> bool {
        self.last
            .is_none_or(|t| now.duration_since(t) >= KEYFRAME_MIN_GAP)
    }

    /// Like [`Self::ready`], and notes the time when it is.
    fn due(&mut self, now: Instant) -> bool {
        if !self.ready(now) {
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
    /// The viewer should hear about the monitors again.
    tell: AtomicBool,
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
    ///
    /// `only`: the one monitor ([`MonitorInfo::id`]) the viewer may see. The
    /// others are never captured, whatever it asks for, and it does not hear
    /// of them; while that one is away, nothing is shared.
    pub fn start(
        session: Arc<Session>,
        req: ScreenRequest,
        cursor: bool,
        monitor: Arc<AtomicU32>,
        only: Option<String>,
    ) -> Result<Self> {
        let capture = CaptureConfig {
            monitor: req.monitor as usize,
            max_fps: u32::from(req.max_fps.clamp(1, 240)),
            cursor,
            only,
        };
        let limited = capture.only.is_some();
        // Until the capture runs, input must not reach the other monitors.
        monitor.store(
            if limited { NO_MONITOR } else { req.monitor },
            Ordering::Relaxed,
        );
        let away = capture
            .only
            .as_deref()
            .is_some_and(|id| find_monitor(id).is_none());
        let (capturer, slot) = if away {
            Capturer::idle() // `Watch` tells the viewer and waits
        } else {
            Capturer::start(capture.clone())?
        };
        if limited {
            monitor.store(index_of(&capturer), Ordering::Relaxed);
        }
        let shared = Arc::new(Shared {
            flow: Mutex::new(Flow::default()),
            flow_cond: Condvar::new(),
            stop: AtomicBool::new(false),
            keyframe: AtomicBool::new(false),
            tell: AtomicBool::new(false),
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
                    if let Err(e) = encode_loop(&shared, &slot, req, audio_on, &tx, create_encoder)
                    {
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
        let mut cfg = cap.cfg.clone();
        cfg.cursor = cursor;
        if let Some(c) = cap.capturer.as_mut() {
            c.restart(cfg.clone())?;
        }
        // Only once it worked: a switch that failed is tried again next time.
        cap.cfg = cfg;
        Ok(())
    }

    /// Change which monitor the viewer may see (`only` of [`Self::start`]),
    /// effective immediately. `None`: the one it sees stays until it picks
    /// another.
    pub fn limit(&self, only: Option<String>) {
        let mut guard = self.shared.capture.lock().unwrap();
        let cap = &mut *guard;
        if cap.cfg.only == only {
            return;
        }
        let Some(capturer) = cap.capturer.as_mut() else {
            return; // stopping
        };
        cap.cfg.only = only;
        match &cap.cfg.only {
            None => cap.cfg.monitor = capturer.index().unwrap_or(0),
            Some(id) if capturer.shows(id) => {}
            Some(_) => {
                if let Err(e) = capturer.restart(cap.cfg.clone()) {
                    tracing::info!("sharing paused: {e:#}");
                    capturer.pause();
                }
            }
        }
        self.shared
            .monitor
            .store(index_of(capturer), Ordering::Relaxed);
        self.shared.keyframe.store(true, Ordering::Relaxed);
        self.shared.tell.store(true, Ordering::Relaxed);
    }

    /// Still sharing, or waiting for the monitor to share; false once it gave up.
    pub fn is_running(&self) -> bool {
        self.encoder_thread
            .as_ref()
            .is_some_and(|t| !t.is_finished())
    }

    pub fn request_keyframe(&self) {
        self.shared.keyframe_asked.store(true, Ordering::Relaxed);
    }

    pub fn stop(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        {
            // Under the lock the encoder waits with: set between its look at
            // the flag and its wait, the wake-up below would be missed.
            let _flow = self.shared.flow.lock().unwrap();
            self.shared.stop.store(true, Ordering::Relaxed);
        }
        self.shared.flow_cond.notify_all();
        // Before the encoder is waited for: with a viewer that stopped reading
        // it sits on a full channel, and only the sender going away frees it.
        self.sender_task.abort();
        self.audio.take();
        let capturer = self.shared.capture.lock().unwrap().capturer.take();
        if let Some(c) = capturer {
            c.stop();
        }
        if let Some(t) = self.encoder_thread.take() {
            let _ = t.join();
        }
        if self.shared.capture.lock().unwrap().cfg.only.is_some() {
            self.shared.monitor.store(NO_MONITOR, Ordering::Relaxed);
        }
        self.stats_task.abort();
    }
}

/// The monitor `capturer` shows, for [`Shared::monitor`].
fn index_of(capturer: &Capturer) -> u32 {
    capturer.index().map_or(NO_MONITOR, |i| i as u32)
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

/// What [`Watch::check`] saw.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Seen {
    Nothing,
    /// The viewer should hear about the monitors again.
    Changed,
    /// The only monitor that may be shared just went away; sharing waits.
    Away,
}

/// Keeps an eye on the monitors while sharing.
struct Watch {
    checked: Instant,
    /// The monitors the viewer was last told about.
    told: Vec<MonitorInfo>,
    /// Since when no monitor could be shared.
    lost: Option<Instant>,
    /// The only monitor that may be shared is away, and the viewer knows.
    away: bool,
}

impl Watch {
    fn new() -> Self {
        Self {
            checked: Instant::now(),
            told: peerdesk_capture::monitors().unwrap_or_default(),
            lost: None,
            away: false,
        }
    }

    /// Look at the monitors when it is time (at once when the capture
    /// ended). The shared one went away: share the main screen instead, or
    /// wait for it when no other may be shared.
    fn check(&mut self, shared: &Shared, slot: &FrameSlot) -> Result<Seen> {
        let ended = slot.is_closed();
        if !ended && self.checked.elapsed() < WATCH_EVERY {
            return Ok(Seen::Nothing);
        }
        let waiting = self.lost.is_some() || self.away;
        if ended && waiting && self.checked.elapsed() < Duration::from_millis(500) {
            // Waiting for a monitor: don't spin.
            thread::sleep(Duration::from_millis(200));
            return Ok(Seen::Nothing);
        }
        self.checked = Instant::now();
        let mut tell = false;
        let mut cap = shared.capture.lock().unwrap();
        let cfg = cap.cfg.clone();
        let Some(capturer) = cap.capturer.as_mut() else {
            return Ok(Seen::Nothing); // stopping
        };
        let limited = cfg.only.is_some();
        let (gone, moved) = match cfg.only.as_deref().map(find_monitor) {
            Some(Some(i)) => (false, shared.monitor.load(Ordering::Relaxed) != i as u32),
            Some(None) => (true, false),
            None => (!capturer.is_present(), false),
        };
        if gone && limited {
            let first = !std::mem::replace(&mut self.away, true);
            // It may stay away for as long as it likes.
            self.lost = None;
            capturer.pause();
            shared.monitor.store(NO_MONITOR, Ordering::Relaxed);
            return Ok(if first { Seen::Away } else { Seen::Nothing });
        }
        self.away = false;
        if !ended && !gone {
            self.lost = None; // started again from outside (`ScreenHost::limit`)
        }
        if ended || gone || moved {
            // Still there (the capture ended for another reason, or other
            // monitors came or went): the same monitor again. Gone: the main
            // screen.
            let next = CaptureConfig {
                monitor: if gone { 0 } else { cfg.monitor },
                ..cfg
            };
            match capturer.restart(next.clone()) {
                Ok(()) => {
                    let now = if limited {
                        index_of(capturer)
                    } else {
                        next.monitor as u32
                    };
                    tracing::info!(
                        "shared monitor {}; now sharing monitor {now}",
                        if gone {
                            "went away"
                        } else {
                            "stopped or moved"
                        },
                    );
                    cap.cfg = next;
                    shared.monitor.store(now, Ordering::Relaxed);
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
        Ok(if tell { Seen::Changed } else { Seen::Nothing })
    }
}

/// The monitors, as the viewer is told about them: all, or just `only`.
fn monitor_list(only: Option<&str>) -> Vec<peerdesk_proto::MonitorDesc> {
    let primary = peerdesk_capture::primary_index();
    peerdesk_capture::monitors()
        .unwrap_or_default()
        .into_iter()
        .filter(|m| only.is_none_or(|id| m.id == id))
        .map(|m| peerdesk_proto::MonitorDesc {
            index: m.index as u32,
            name: if Some(m.index) == primary {
                peerdesk_proto::PRIMARY_MONITOR.into()
            } else {
                m.name
            },
            width: m.width,
            height: m.height,
        })
        .collect()
}

/// An encoder that delivers nothing for this long is given up on.
const SILENT_FOR: Duration = Duration::from_secs(2);

/// Captured frames come only when the screen changes, so the newest one is
/// kept: on a still screen it is encoded again when the viewer needs a key
/// frame, or when the encoder took it without delivering a picture. Without
/// that the viewer would see nothing until something moves here.
fn encode_loop(
    shared: &Shared,
    slot: &FrameSlot,
    req: ScreenRequest,
    audio: bool,
    tx: &mpsc::Sender<Outgoing>,
    mut create: impl FnMut(EncoderPreference, EncoderConfig) -> Result<(Box<dyn Encoder>, String)>,
) -> Result<()> {
    let mut preference = req.encoder;
    // The newest frame.
    let mut last: Option<Frame> = None;
    // The viewer has not got `last` yet.
    let mut owed = false;
    let mut silent_since: Option<Instant> = None;
    let mut taken_at: Option<Instant> = None;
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
    let pace =
        (!peerdesk_capture::limits_rate()).then(|| Duration::from_secs_f64(1.0 / f64::from(fps)));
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

        match watch.check(shared, slot)? {
            Seen::Nothing => {}
            Seen::Changed => tell = true,
            Seen::Away => {
                let reason = peerdesk_proto::stop_reason::MONITOR_AWAY.into();
                let _ = tx.blocking_send(Outgoing::Stopped(reason));
            }
        }
        tell |= shared.tell.swap(false, Ordering::Relaxed);
        // Newer frames replace the waiting one meanwhile, so none is missed.
        if let (Some(pace), Some(at)) = (pace, taken_at) {
            thread::sleep(pace.saturating_sub(at.elapsed()));
        }
        if last.as_ref().is_some_and(|f| f.epoch != slot.epoch()) {
            last = None; // another screen may be shared now
        }
        if let Some(frame) = slot.take(Duration::from_millis(if owed { 50 } else { 200 })) {
            taken_at = Some(Instant::now());
            if let Some(old) = last.replace(frame) {
                slot.recycle(old.data);
            }
        } else if (owed
            || tell
            || shared.keyframe.load(Ordering::Relaxed)
            // A viewer's request, once its gap has passed: on a screen that
            // does not change nothing else would ever answer it.
            || (shared.keyframe_asked.load(Ordering::Relaxed) && kf_gap.ready(Instant::now())))
            // Not when another capture took over during the wait: that
            // monitor may no longer be shared.
            && let Some(frame) = last.as_mut().filter(|f| f.epoch == slot.epoch())
        {
            // Still what the screen shows. A time of its own: decoders tell
            // frames apart by it.
            frame.captured_at = Instant::now();
            frame.captured_unix_us = peerdesk_capture::unix_us();
        } else {
            continue;
        }
        let Some(frame) = last.as_ref() else {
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
            let (enc, encoder_name) = create(preference, cfg)?;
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
            let only = shared.capture.lock().unwrap().cfg.only.clone();
            let _ = tx.blocking_send(Outgoing::Info(ScreenInfo {
                source_width: frame.width,
                source_height: frame.height,
                monitor: shared.monitor.load(Ordering::Relaxed),
                monitors: monitor_list(only.as_deref()),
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
            // The picture matters more than its size: go on without.
            if let Err(e) = enc.set_bitrate(target) {
                tracing::debug!("changing the bitrate: {e:#}");
            }
        }

        let t0 = Instant::now();
        let scaled = scaler.scale(&frame.data, frame.width, frame.height, w, h)?;
        let result = enc.encode(scaled, started.elapsed().as_millis() as u64);
        let encode_us = t0.elapsed().as_micros() as u32;
        let host_latency_us = frame.captured_at.elapsed().as_micros() as u32;
        let captured_unix_us = frame.captured_unix_us;

        let encoded = match result {
            Ok(Some(encoded)) => encoded,
            Ok(None) => {
                let silent = silent_since.get_or_insert_with(Instant::now).elapsed();
                owed = silent < SILENT_FOR;
                if !owed && preference == EncoderPreference::Gpu {
                    tracing::warn!("GPU encoder delivers no picture, using CPU");
                    preference = EncoderPreference::Cpu;
                    encoder = None;
                    silent_since = None;
                    owed = true;
                }
                continue;
            }
            // Graphics drivers fail in many ways; the CPU encoder always works.
            Err(e) if preference == EncoderPreference::Gpu => {
                tracing::warn!("GPU encoder failed, using CPU: {e:#}");
                preference = EncoderPreference::Cpu;
                encoder = None;
                silent_since = None;
                owed = true;
                continue;
            }
            Err(e) => return Err(e),
        };
        owed = false;
        silent_since = None;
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
    use peerdesk_codec::EncodedFrame;

    /// Swallows the first `swallow` frames, or fails on every one.
    struct Fake {
        cfg: EncoderConfig,
        swallow: u32,
        fail: bool,
        keyframe: bool,
    }

    impl Encoder for Fake {
        fn encode(&mut self, _: &[u8], _: u64) -> Result<Option<EncodedFrame>> {
            anyhow::ensure!(!self.fail, "driver gone");
            if self.swallow > 0 {
                self.swallow -= 1;
                return Ok(None);
            }
            Ok(Some(EncodedFrame {
                data: vec![1],
                keyframe: std::mem::take(&mut self.keyframe),
            }))
        }
        fn request_keyframe(&mut self) {
            self.keyframe = true;
        }
        fn set_bitrate(&mut self, _: u32) -> Result<()> {
            Ok(())
        }
        fn config(&self) -> EncoderConfig {
            self.cfg
        }
    }

    /// Runs the encoder on a screen that shows one frame and never changes.
    /// The GPU encoder is `gpu(cfg)`, the CPU one always works.
    fn still_screen(
        gpu: impl Fn(EncoderConfig) -> Fake + Send + 'static,
        test: impl FnOnce(&Shared, &mut dyn FnMut() -> Option<Outgoing>),
    ) {
        let shared = Arc::new(Shared {
            flow: Mutex::new(Flow::default()),
            flow_cond: Condvar::new(),
            stop: AtomicBool::new(false),
            keyframe: AtomicBool::new(false),
            tell: AtomicBool::new(false),
            keyframe_asked: AtomicBool::new(false),
            target_kbps: AtomicU32::new(0),
            capture: Mutex::new(Capture {
                capturer: None,
                cfg: CaptureConfig::default(),
            }),
            monitor: Arc::new(AtomicU32::new(0)),
        });
        let slot = FrameSlot::default();
        slot.offer(64, 64, vec![0; 64 * 64 * 4]);
        let (tx, mut rx) = mpsc::channel(4);
        let req = ScreenRequest {
            encoder: EncoderPreference::Gpu,
            ..ScreenRequest::default()
        };
        let running = shared.clone();
        let thread = thread::spawn(move || {
            encode_loop(&running, &slot, req, false, &tx, |pref, cfg| {
                let fake = if pref == EncoderPreference::Gpu {
                    gpu(cfg)
                } else {
                    working(cfg)
                };
                Ok((Box::new(fake), format!("{pref:?}")))
            })
        });
        let mut next = || {
            let deadline = Instant::now() + Duration::from_secs(5);
            while Instant::now() < deadline {
                if let Ok(out) = rx.try_recv() {
                    return Some(out);
                }
                thread::sleep(Duration::from_millis(5));
            }
            None
        };
        test(&shared, &mut next);
        shared.stop.store(true, Ordering::Relaxed);
        shared.flow_cond.notify_all();
        thread.join().unwrap().unwrap();
    }

    fn working(cfg: EncoderConfig) -> Fake {
        Fake {
            cfg,
            swallow: 0,
            fail: false,
            keyframe: true,
        }
    }

    fn encoder_of(out: Option<Outgoing>) -> String {
        match out {
            Some(Outgoing::Info(i)) => i.encoder,
            _ => panic!("expected the screen info"),
        }
    }

    fn is_keyframe(out: Option<Outgoing>) -> bool {
        let Some(Outgoing::Frame { bytes }) = out else {
            panic!("expected a frame");
        };
        VideoFrameHeader::decode_from(&bytes[1..])
            .unwrap()
            .0
            .keyframe
    }

    #[test]
    fn a_swallowed_first_frame_is_sent_again() {
        let slow = |cfg| Fake {
            swallow: 1,
            ..working(cfg)
        };
        still_screen(slow, |_, next| {
            assert_eq!(encoder_of(next()), "Gpu");
            assert!(is_keyframe(next()));
        });
    }

    #[test]
    fn a_still_screen_answers_a_keyframe_request() {
        still_screen(working, |shared, next| {
            encoder_of(next());
            assert!(is_keyframe(next()));
            shared.keyframe.store(true, Ordering::Relaxed);
            assert!(is_keyframe(next()));
        });
    }

    #[test]
    fn a_still_screen_answers_a_viewers_keyframe_request() {
        still_screen(working, |shared, next| {
            encoder_of(next());
            assert!(is_keyframe(next()));
            // Twice: the second one waits for the gap, and is not lost.
            for _ in 0..2 {
                // The viewer has the frames so far: no more than two may be
                // on their way.
                let mut flow = shared.flow.lock().unwrap();
                flow.acked = flow.sent;
                drop(flow);
                shared.flow_cond.notify_all();
                shared.keyframe_asked.store(true, Ordering::Relaxed);
                assert!(is_keyframe(next()));
            }
        });
    }

    #[test]
    fn a_failing_gpu_encoder_gives_way_to_the_cpu() {
        let broken = |cfg| Fake {
            fail: true,
            ..working(cfg)
        };
        still_screen(broken, |_, next| {
            assert_eq!(encoder_of(next()), "Gpu");
            assert_eq!(encoder_of(next()), "Cpu");
            assert!(is_keyframe(next()));
        });
    }

    #[test]
    fn a_silent_gpu_encoder_gives_way_to_the_cpu() {
        let silent = |cfg| Fake {
            swallow: u32::MAX,
            ..working(cfg)
        };
        still_screen(silent, |_, next| {
            assert_eq!(encoder_of(next()), "Gpu");
            assert_eq!(encoder_of(next()), "Cpu");
            assert!(is_keyframe(next()));
        });
    }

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
