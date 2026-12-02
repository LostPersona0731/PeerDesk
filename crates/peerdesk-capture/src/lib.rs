//! Capture layer (Aşama 3).
//!
//! Windows.Graphics.Capture for frames, cursor sent separately,
//! WASAPI loopback for audio.

/// A captured BGRA frame.
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub timestamp_us: u64,
    pub data: Vec<u8>,
}

/// Cursor position in host-screen pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CursorState {
    pub x: i32,
    pub y: i32,
    pub visible: bool,
}
