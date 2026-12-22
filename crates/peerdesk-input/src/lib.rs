//! Remote input: key mapping (viewer side) and injection (host side).
//!
//! Keys travel as hardware scancodes, not characters. The host's own keyboard
//! layout turns them into text, so a Turkish Q or F layout, AltGr combinations
//! and shortcuts behave exactly as on a local keyboard.

mod keymap;
#[cfg(windows)]
mod windows;

pub use keymap::code_to_scancode;
pub use peerdesk_proto::{BlockedBy, CursorShape, InputEvent, MouseButton};
#[cfg(windows)]
pub use windows::{
    Injector, KeyGrab, LOCAL_PRIORITY, LocalInputWatch, MonitorRect, cursor_shape,
    enable_dpi_awareness, give_focus_back, input_blocked, local_input_active, monitor_rect,
    monitors, mouse_button_down,
};

/// Map a normalised `0.0..=1.0` coordinate to a pixel on a `size`-pixel axis.
pub fn to_pixels(norm: f32, size: u32) -> i32 {
    (norm.clamp(0.0, 1.0) * size.saturating_sub(1) as f32).round() as i32
}

#[cfg(not(windows))]
pub struct Injector;

#[cfg(not(windows))]
impl Injector {
    pub fn new(_monitor: usize) -> anyhow::Result<Self> {
        anyhow::bail!("remote input is only implemented on Windows for now")
    }
    pub fn apply(&mut self, _ev: InputEvent) -> anyhow::Result<()> {
        Ok(())
    }
}

#[cfg(not(windows))]
pub fn enable_dpi_awareness() {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scaling() {
        assert_eq!(to_pixels(0.0, 1920), 0);
        assert_eq!(to_pixels(1.0, 1920), 1919);
        assert_eq!(to_pixels(2.0, 1920), 1919);
        assert_eq!(to_pixels(-1.0, 1920), 0);
        assert_eq!(to_pixels(0.5, 1081), 540);
    }
}
