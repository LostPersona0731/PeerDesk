use std::{
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use anyhow::Result;
use peerdesk_capture::{CaptureConfig, Capturer};
use peerdesk_codec::{
    Encoder, EncoderConfig, OpenH264Encoder, Scaler, default_bitrate_kbps, fit_within,
};
use peerdesk_net::Session;
use peerdesk_proto::{ControlMessage, ScreenInfo, ScreenRequest, VideoFrameHeader};
use tokio::sync::mpsc;

use crate::MAX_IN_FLIGHT;

#[derive(Default)]
struct Flow {
    sent: u64,
    acked: u64,
}

struct Shared {
    flow: Mutex<Flow>,
    flow_cond: Condvar,
    stop: AtomicBool,
    keyframe: AtomicBool,
}

/// A running screen share. Stops when dropped.
pub struct ScreenHost {
    shared: Arc<Shared>,
    encoder_thread: Option<thread::JoinHandle<()>>,
    sender_task: tokio::task::JoinHandle<()>,
    capturer: Option<Capturer>,
}

impl ScreenHost {
    /// Start capturing and streaming to `session`.
    pub fn start(session: Arc<Session>, req: ScreenRequest) -> Result<Self> {
        let (capturer, slot) = Capturer::start(CaptureConfig {
            monitor: req.monitor as usize,
            max_fps: u32::from(req.max_fps.clamp(1, 240)),
            cursor: true,
        })?;
        let shared = Arc::new(Shared {
            flow: Mutex::new(Flow::default()),
            flow_cond: Condvar::new(),
            stop: AtomicBool::new(false),
            keyframe: AtomicBool::new(false),
        });

        // Encoder thread -> async sender. Small buffer: flow control lives in `Flow`.
        let (tx, mut rx) = mpsc::channel::<Outgoing>(4);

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

        let encoder_thread = thread::Builder::new()
            .name("peerdesk-encoder".into())
            .spawn({
                let shared = shared.clone();
                move || {
                    if let Err(e) = encode_loop(&shared, &slot, req, &tx) {
                        tracing::warn!("screen encoder stopped: {e:#}");
                        let _ = tx.blocking_send(Outgoing::Stopped(format!("{e:#}")));
                    }
                }
            })?;

        Ok(Self {
            shared,
            encoder_thread: Some(encoder_thread),
            sender_task,
            capturer: Some(capturer),
        })
    }

    /// Viewer acknowledged frame `seq`.
    pub fn on_ack(&self, seq: u64) {
        let mut flow = self.shared.flow.lock().unwrap();
        flow.acked = flow.acked.max(seq);
        drop(flow);
        self.shared.flow_cond.notify_all();
    }

    pub fn request_keyframe(&self) {
        self.shared.keyframe.store(true, Ordering::Relaxed);
    }

    pub fn stop(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        self.shared.flow_cond.notify_all();
        if let Some(c) = self.capturer.take() {
            c.stop();
        }
        if let Some(t) = self.encoder_thread.take() {
            let _ = t.join();
        }
        self.sender_task.abort();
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

fn encode_loop(
    shared: &Shared,
    slot: &peerdesk_capture::FrameSlot,
    req: ScreenRequest,
    tx: &mpsc::Sender<Outgoing>,
) -> Result<()> {
    let mut encoder: Option<OpenH264Encoder> = None;
    let mut scaler = Scaler::new();
    let started = Instant::now();
    let threads = thread::available_parallelism()
        .map(|n| (n.get() / 2).clamp(2, 4) as u16)
        .unwrap_or(2);

    loop {
        // Wait until the viewer has room for another frame.
        {
            let flow = shared.flow.lock().unwrap();
            let _flow = shared
                .flow_cond
                .wait_while(flow, |f| {
                    f.sent - f.acked >= MAX_IN_FLIGHT && !shared.stop.load(Ordering::Relaxed)
                })
                .unwrap();
        }
        if shared.stop.load(Ordering::Relaxed) {
            return Ok(());
        }

        let Some(frame) = slot.take(Duration::from_millis(200)) else {
            if slot.is_closed() {
                anyhow::bail!("screen capture ended");
            }
            continue;
        };

        let (w, h) = fit_within(frame.width, frame.height, req.max_width, req.max_height);
        let reconfigure = encoder
            .as_ref()
            .is_none_or(|e| (e.config().width, e.config().height) != (w, h));
        if reconfigure {
            let fps = u32::from(req.max_fps.clamp(1, 240));
            let bitrate_kbps = if req.bitrate_kbps == 0 {
                default_bitrate_kbps(w, h, fps)
            } else {
                req.bitrate_kbps
            };
            encoder = Some(OpenH264Encoder::new(EncoderConfig {
                width: w,
                height: h,
                fps,
                bitrate_kbps,
                threads,
            })?);
            let _ = tx.blocking_send(Outgoing::Info(ScreenInfo {
                width: w,
                height: h,
                source_width: frame.width,
                source_height: frame.height,
                max_fps: req.max_fps,
                bitrate_kbps,
            }));
        }
        let enc = encoder.as_mut().expect("encoder configured above");
        if shared.keyframe.swap(false, Ordering::Relaxed) {
            enc.request_keyframe();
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
            flow.sent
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
