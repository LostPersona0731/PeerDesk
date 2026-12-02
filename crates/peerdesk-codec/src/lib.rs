//! Video codec layer (Aşama 3 / 6).

/// Available encoder backends.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EncoderKind {
    /// CPU, x264 (default).
    #[default]
    X264,
    /// CPU, Cisco openh264 (fallback).
    OpenH264,
    /// NVIDIA GPU.
    Nvenc,
}

#[derive(Debug, Clone, Copy)]
pub struct EncoderConfig {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate_kbps: u32,
    pub threads: u8,
}

/// One encoded H.264 access unit.
pub struct EncodedFrame {
    pub data: Vec<u8>,
    pub keyframe: bool,
    pub timestamp_us: u64,
}

pub trait Encoder: Send {
    /// Encode one BGRA frame. `None` when the encoder buffered it.
    fn encode(&mut self, bgra: &[u8], stride: u32, timestamp_us: u64) -> Option<EncodedFrame>;
    /// Force the next frame to be a keyframe (new viewer, heavy loss).
    fn request_keyframe(&mut self);
    /// Adaptive bitrate hook.
    fn set_bitrate(&mut self, kbps: u32);
}
