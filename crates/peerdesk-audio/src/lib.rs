//! System audio for screen sharing.
//!
//! - [`opus`]: Opus encoder/decoder (libopus transpiled to Rust, BSD; no C
//!   toolchain needed).
//! - [`LoopbackCapture`]: what the host's speakers play (WASAPI loopback),
//!   delivered as 10 ms frames of 48 kHz stereo `i16`.

pub mod jitter;
pub mod opus;
#[cfg(windows)]
mod wasapi;

#[cfg(windows)]
pub use wasapi::{LoopbackCapture, Playback};

/// Sample rate of everything we capture, encode and decode.
pub const SAMPLE_RATE: u32 = 48_000;
pub const CHANNELS: usize = 2;
/// 10 ms: low latency, still efficient for Opus.
pub const FRAME_SAMPLES: usize = 480;
/// Interleaved samples in one frame.
pub const FRAME_LEN: usize = FRAME_SAMPLES * CHANNELS;
