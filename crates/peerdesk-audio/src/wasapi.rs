//! WASAPI loopback: capture what the default output device plays.

#![allow(unsafe_code)]

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

use anyhow::{Context, Result};
use windows::Win32::{
    Media::Audio::{
        AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
        AUDCLNT_STREAMFLAGS_LOOPBACK, AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, IAudioCaptureClient,
        IAudioClient, IMMDeviceEnumerator, MMDeviceEnumerator, WAVEFORMATEX, eConsole, eRender,
    },
    Media::Multimedia::WAVE_FORMAT_IEEE_FLOAT,
    System::Com::{CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx},
};

use crate::{CHANNELS, FRAME_LEN, SAMPLE_RATE};

/// Running loopback capture. Stops when dropped.
pub struct LoopbackCapture {
    stop: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}

impl LoopbackCapture {
    /// Start capturing; `on_frame` gets every 10 ms frame (interleaved stereo).
    /// Nothing is delivered while no application plays audio.
    pub fn start(on_frame: impl FnMut(&[i16]) + Send + 'static) -> Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let thread = thread::Builder::new()
            .name("peerdesk-audio".into())
            .spawn({
                let stop = stop.clone();
                move || {
                    let mut on_frame = on_frame;
                    if let Err(e) = run(&stop, &ready_tx, &mut on_frame) {
                        tracing::warn!("audio capture stopped: {e:#}");
                        let _ = ready_tx.send(Err(e));
                    }
                }
            })?;
        match ready_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(())) => Ok(Self {
                stop,
                thread: Some(thread),
            }),
            Ok(Err(e)) => Err(e),
            Err(_) => anyhow::bail!("audio device did not start"),
        }
    }
}

impl Drop for LoopbackCapture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn run(
    stop: &AtomicBool,
    ready: &std::sync::mpsc::Sender<Result<()>>,
    on_frame: &mut dyn FnMut(&[i16]),
) -> Result<()> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let devices: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).context("device enumerator")?;
        let device = devices
            .GetDefaultAudioEndpoint(eRender, eConsole)
            .context("no audio output device")?;
        let client: IAudioClient = device.Activate(CLSCTX_ALL, None).context("audio client")?;

        // Ask for 48 kHz stereo float; Windows resamples from the mix format.
        let block_align = (CHANNELS * 4) as u16;
        let format = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_IEEE_FLOAT as u16,
            nChannels: CHANNELS as u16,
            nSamplesPerSec: SAMPLE_RATE,
            nAvgBytesPerSec: SAMPLE_RATE * u32::from(block_align),
            nBlockAlign: block_align,
            wBitsPerSample: 32,
            cbSize: 0,
        };
        client
            .Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_LOOPBACK
                    | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
                    | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
                // 50 ms buffer in 100 ns units; we drain it every 5 ms.
                500_000,
                0,
                &format,
                None,
            )
            .context("initialise loopback capture")?;
        let capture: IAudioCaptureClient = client.GetService().context("capture client")?;
        client.Start().context("start capture")?;
        let _ = ready.send(Ok(()));

        let mut pending: Vec<i16> = Vec::with_capacity(FRAME_LEN * 4);
        while !stop.load(Ordering::Relaxed) {
            thread::sleep(Duration::from_millis(5));
            loop {
                let packet = capture.GetNextPacketSize()?;
                if packet == 0 {
                    break;
                }
                let mut data = std::ptr::null_mut();
                let mut frames = 0u32;
                let mut flags = 0u32;
                capture.GetBuffer(&mut data, &mut frames, &mut flags, None, None)?;
                let samples = frames as usize * CHANNELS;
                if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null() {
                    pending.resize(pending.len() + samples, 0);
                } else {
                    let floats = std::slice::from_raw_parts(data.cast::<f32>(), samples);
                    pending.extend(
                        floats
                            .iter()
                            .map(|&s| (s.clamp(-1.0, 1.0) * 32767.0) as i16),
                    );
                }
                capture.ReleaseBuffer(frames)?;
            }
            let mut start = 0;
            while pending.len() - start >= FRAME_LEN {
                on_frame(&pending[start..start + FRAME_LEN]);
                start += FRAME_LEN;
            }
            pending.drain(..start);
        }
        let _ = client.Stop();
    }
    Ok(())
}

/// Plays received audio on the default output device with a small jitter
/// buffer. Stops when dropped.
pub struct Playback {
    buffer: Arc<std::sync::Mutex<std::collections::VecDeque<i16>>>,
    stop: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}

/// Start playing once this much audio is buffered (absorbs network jitter).
const PLAYBACK_TARGET: usize = 3 * FRAME_LEN;
/// Never let the buffer grow beyond this: drop old audio instead of lagging.
const PLAYBACK_MAX: usize = 12 * FRAME_LEN;

impl Playback {
    pub fn start() -> Result<Self> {
        let buffer = Arc::new(std::sync::Mutex::new(std::collections::VecDeque::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let thread = thread::Builder::new()
            .name("peerdesk-playback".into())
            .spawn({
                let (buffer, stop) = (buffer.clone(), stop.clone());
                move || {
                    if let Err(e) = render(&stop, &ready_tx, &buffer) {
                        tracing::warn!("audio playback stopped: {e:#}");
                        let _ = ready_tx.send(Err(e));
                    }
                }
            })?;
        match ready_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(())) => Ok(Self {
                buffer,
                stop,
                thread: Some(thread),
            }),
            Ok(Err(e)) => Err(e),
            Err(_) => anyhow::bail!("audio output did not start"),
        }
    }

    /// Queue interleaved stereo samples.
    pub fn push(&self, samples: &[i16]) {
        let mut b = self.buffer.lock().unwrap();
        b.extend(samples);
        if b.len() > PLAYBACK_MAX {
            let excess = b.len() - PLAYBACK_TARGET;
            b.drain(..excess - excess % CHANNELS);
        }
    }

    /// Buffered audio in milliseconds.
    pub fn buffered_ms(&self) -> u32 {
        (self.buffer.lock().unwrap().len() / CHANNELS * 1000 / SAMPLE_RATE as usize) as u32
    }
}

impl Drop for Playback {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn render(
    stop: &AtomicBool,
    ready: &std::sync::mpsc::Sender<Result<()>>,
    buffer: &std::sync::Mutex<std::collections::VecDeque<i16>>,
) -> Result<()> {
    use windows::Win32::Media::Audio::IAudioRenderClient;
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let devices: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).context("device enumerator")?;
        let device = devices
            .GetDefaultAudioEndpoint(eRender, eConsole)
            .context("no audio output device")?;
        let client: IAudioClient = device.Activate(CLSCTX_ALL, None).context("audio client")?;
        let format = float_format();
        client
            .Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
                // 30 ms device buffer.
                300_000,
                0,
                &format,
                None,
            )
            .context("initialise playback")?;
        let size = client.GetBufferSize()?;
        let out: IAudioRenderClient = client.GetService().context("render client")?;
        client.Start().context("start playback")?;
        let _ = ready.send(Ok(()));

        let mut primed = false;
        while !stop.load(Ordering::Relaxed) {
            thread::sleep(Duration::from_millis(5));
            let padding = client.GetCurrentPadding()?;
            let free = size - padding;
            let mut b = buffer.lock().unwrap();
            if !primed && b.len() >= PLAYBACK_TARGET {
                primed = true;
            }
            if primed && b.is_empty() && padding == 0 {
                // Real underrun: the device ran dry. Build a cushion again.
                primed = false;
            }
            // Hand over only what we have: the device buffer itself is the
            // rest of the jitter buffer.
            let frames = if primed {
                free.min((b.len() / CHANNELS) as u32)
            } else {
                0
            };
            if frames == 0 {
                continue;
            }
            let data = out.GetBuffer(frames)?;
            let dst =
                std::slice::from_raw_parts_mut(data.cast::<f32>(), frames as usize * CHANNELS);
            for (s, v) in dst.iter_mut().zip(b.drain(..frames as usize * CHANNELS)) {
                *s = f32::from(v) / 32768.0;
            }
            drop(b);
            out.ReleaseBuffer(frames, 0)?;
        }
        let _ = client.Stop();
    }
    Ok(())
}

/// 48 kHz stereo 32-bit float; Windows converts to the device's mix format.
fn float_format() -> WAVEFORMATEX {
    let block_align = (CHANNELS * 4) as u16;
    WAVEFORMATEX {
        wFormatTag: WAVE_FORMAT_IEEE_FLOAT as u16,
        nChannels: CHANNELS as u16,
        nSamplesPerSec: SAMPLE_RATE,
        nAvgBytesPerSec: SAMPLE_RATE * u32::from(block_align),
        nBlockAlign: block_align,
        wBitsPerSample: 32,
        cbSize: 0,
    }
}
