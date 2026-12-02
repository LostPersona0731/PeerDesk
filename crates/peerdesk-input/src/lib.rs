//! Input injection (Aşama 4).
//!
//! Keys travel as hardware scancodes (not characters) so Turkish Q/F
//! layouts, AltGr and shortcuts behave exactly like a local keyboard.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseButton {
    Left,
    Right,
    Middle,
    Back,
    Forward,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum InputEvent {
    /// Normalised position, 0.0..=1.0 on both axes of the shared monitor.
    MouseMove {
        x: f32,
        y: f32,
    },
    MouseButton {
        button: MouseButton,
        down: bool,
    },
    Wheel {
        dx: i32,
        dy: i32,
    },
    Key {
        scancode: u16,
        extended: bool,
        down: bool,
    },
}

/// Map a normalised coordinate to host pixels.
pub fn to_pixels(norm: f32, size: u32) -> i32 {
    (norm.clamp(0.0, 1.0) * (size.saturating_sub(1)) as f32).round() as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scaling() {
        assert_eq!(to_pixels(0.0, 1920), 0);
        assert_eq!(to_pixels(1.0, 1920), 1919);
        assert_eq!(to_pixels(2.0, 1920), 1919);
        assert_eq!(to_pixels(0.5, 1081), 540);
    }
}
