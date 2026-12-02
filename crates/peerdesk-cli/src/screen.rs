//! Headless screen viewer: receives the host's stream, decodes it on the CPU
//! and prints live statistics. Can save a PNG snapshot or the raw H.264 stream.

use std::{
    io::Write,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use peerdesk_codec::OpenH264Decoder;
use peerdesk_net::Session;
use peerdesk_stream::viewer::{ReceivedFrame, VideoReceiver};

#[derive(Debug, Clone, Default)]
pub struct ViewOpts {
    pub snapshot: Option<PathBuf>,
    pub record: Option<PathBuf>,
}

#[derive(Default)]
struct Window {
    frames: u32,
    keyframes: u32,
    bytes: u64,
    encode_us: u64,
    host_us: u64,
    decode_us: u64,
    e2e_us: u64,
}

/// Receive and decode until the session ends.
pub async fn run_viewer(session: Arc<Session>, opts: ViewOpts) -> Result<()> {
    let mut receiver = VideoReceiver::new(session);
    // Decoding is CPU work: run it on a dedicated thread, keep only the newest
    // frames queued so a slow decoder never adds latency on the network side.
    let (tx, rx) = std::sync::mpsc::sync_channel::<ReceivedFrame>(8);
    let (err_tx, mut err_rx) = tokio::sync::mpsc::unbounded_channel::<()>();
    let decoder = std::thread::Builder::new()
        .name("peerdesk-decoder".into())
        .spawn(move || decode_loop(rx, opts, err_tx))?;

    loop {
        tokio::select! {
            frame = receiver.next() => {
                let Some(frame) = frame? else { break };
                if tx.send(frame).is_err() {
                    break;
                }
            }
            Some(()) = err_rx.recv() => receiver.decoder_error().await?,
        }
    }
    drop(tx);
    decoder.join().ok();
    Ok(())
}

fn decode_loop(
    rx: std::sync::mpsc::Receiver<ReceivedFrame>,
    opts: ViewOpts,
    err_tx: tokio::sync::mpsc::UnboundedSender<()>,
) {
    let mut decoder = match OpenH264Decoder::new() {
        Ok(d) => d,
        Err(e) => {
            println!("viewer: {e:#}");
            return;
        }
    };
    let mut record = opts
        .record
        .as_ref()
        .and_then(|p| match std::fs::File::create(p) {
            Ok(f) => Some(std::io::BufWriter::new(f)),
            Err(e) => {
                println!("viewer: cannot create {}: {e}", p.display());
                None
            }
        });
    let mut snapshot = opts.snapshot.clone();
    let started = Instant::now();
    let mut rgba = Vec::new();
    let mut win = Window::default();
    let mut win_start = Instant::now();
    let mut total_frames = 0u64;

    while let Ok(frame) = rx.recv() {
        let t0 = Instant::now();
        let decoded = match decoder.decode_rgba(&frame.data, &mut rgba) {
            Ok(d) => d,
            Err(e) => {
                println!("viewer: {e:#}, requesting keyframe");
                let _ = err_tx.send(());
                continue;
            }
        };
        let decode_us = t0.elapsed().as_micros() as u64;
        if let Some(w) = record.as_mut() {
            let _ = w.write_all(&frame.data);
        }
        total_frames += 1;

        let h = frame.header;
        win.frames += 1;
        win.keyframes += u32::from(h.keyframe);
        win.bytes += frame.data.len() as u64;
        win.encode_us += u64::from(h.encode_us);
        win.host_us += u64::from(h.host_latency_us);
        win.decode_us += decode_us;
        // Capture -> decoded. Exact on one machine; across machines it needs
        // synced clocks (Windows time sync is usually within a few ms).
        win.e2e_us += (frame.received_unix_us + decode_us).saturating_sub(h.captured_unix_us);

        if let (Some((w, hgt)), Some(path)) = (decoded, snapshot.as_ref()) {
            // Wait a moment so the snapshot shows a settled picture.
            if started.elapsed() > Duration::from_secs(2) {
                match save_png(path, w, hgt, &rgba) {
                    Ok(()) => println!("viewer: snapshot saved to {}", path.display()),
                    Err(e) => println!("viewer: snapshot failed: {e:#}"),
                }
                snapshot = None;
            }
        }

        let elapsed = win_start.elapsed();
        if elapsed >= Duration::from_secs(1) {
            let n = u64::from(win.frames.max(1));
            println!(
                "video: {:>3} fps  {:>6.2} Mbit/s  key {}  encode {:>5.1} ms  host {:>5.1} ms  decode {:>5.1} ms  capture->screen {:>5.1} ms",
                (f64::from(win.frames) / elapsed.as_secs_f64()).round(),
                win.bytes as f64 * 8.0 / 1e6 / elapsed.as_secs_f64(),
                win.keyframes,
                win.encode_us as f64 / n as f64 / 1000.0,
                win.host_us as f64 / n as f64 / 1000.0,
                win.decode_us as f64 / n as f64 / 1000.0,
                win.e2e_us as f64 / n as f64 / 1000.0,
            );
            win = Window::default();
            win_start = Instant::now();
        }
    }
    if let Some(w) = record.as_mut() {
        let _ = w.flush();
    }
    println!("viewer: {total_frames} frames decoded");
}

fn save_png(path: &PathBuf, width: u32, height: u32, rgba: &[u8]) -> Result<()> {
    let file = std::fs::File::create(path).with_context(|| format!("{}", path.display()))?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), width, height);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header()?.write_image_data(rgba)?;
    Ok(())
}
