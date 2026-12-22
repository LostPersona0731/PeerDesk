//! The Windows key and other system shortcuts for the viewer
//! (see `peerdesk_input::KeyGrab`).
//!
//! The keyboard hook runs in a small helper copy of this program, started
//! with [`FLAG`]: Windows gives a low-level hook no keys while a window of
//! the hook's own process is in front, and the viewer window being in front
//! is exactly when the keys are wanted.
//!
//! The app writes `1` (take keys) or `0` (pause) lines to the helper's stdin
//! and reads `scancode extended down` lines from its stdout. The helper ends
//! when its stdin closes, so it never outlives the app.

use peerdesk_proto::InputEvent;

pub const FLAG: &str = "--key-grab";

/// One key line from the helper.
fn parse(line: &str) -> Option<InputEvent> {
    let mut it = line.split_whitespace();
    let scancode = it.next()?.parse().ok()?;
    let extended = it.next()? == "1";
    let down = it.next()? == "1";
    Some(InputEvent::Key {
        scancode,
        extended,
        down,
    })
}

fn format(ev: &InputEvent) -> Option<String> {
    let InputEvent::Key {
        scancode,
        extended,
        down,
    } = ev
    else {
        return None;
    };
    Some(format!(
        "{scancode} {} {}",
        u8::from(*extended),
        u8::from(*down)
    ))
}

#[cfg(windows)]
pub use imp::{Helper, helper_main};

#[cfg(windows)]
mod imp {
    use std::{
        io::{BufRead, BufReader, Write},
        process::{Child, ChildStdin, Command, Stdio},
    };

    use anyhow::{Context, Result};
    use peerdesk_proto::InputEvent;

    use super::{FLAG, format, parse};

    /// Helper mode: `peerdesk-app --key-grab <window>`.
    pub fn helper_main(window: isize) {
        let grab = peerdesk_input::KeyGrab::start(window, |ev| {
            if let Some(line) = format(&ev) {
                let mut out = std::io::stdout().lock();
                let _ = writeln!(out, "{line}");
                let _ = out.flush();
            }
        });
        let Ok(grab) = grab else { return };
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            grab.set_window(if line.trim() == "1" { window } else { 0 });
        }
    }

    /// The app's handle on a running helper; stops it when dropped.
    pub struct Helper {
        child: Child,
        stdin: ChildStdin,
    }

    impl Helper {
        /// Start taking system keys for `window`; `on_key` gets them, on a
        /// thread of its own.
        pub fn spawn(window: isize, on_key: impl Fn(InputEvent) + Send + 'static) -> Result<Self> {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            let mut child = Command::new(std::env::current_exe()?)
                .arg(FLAG)
                .arg(window.to_string())
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .creation_flags(CREATE_NO_WINDOW)
                .spawn()?;
            let stdout = child.stdout.take().context("helper stdout")?;
            let stdin = child.stdin.take().context("helper stdin")?;
            std::thread::Builder::new()
                .name("key-grab-read".into())
                .spawn(move || {
                    for line in BufReader::new(stdout).lines() {
                        let Ok(line) = line else { break };
                        if let Some(ev) = parse(&line) {
                            on_key(ev);
                        }
                    }
                })?;
            Ok(Self { child, stdin })
        }

        /// Take the keys (`true`) or leave them to this computer for now.
        /// `false` when the helper is gone and a new one is needed.
        pub fn set_active(&mut self, on: bool) -> bool {
            matches!(self.child.try_wait(), Ok(None))
                && writeln!(self.stdin, "{}", u8::from(on)).is_ok()
                && self.stdin.flush().is_ok()
        }
    }

    impl Drop for Helper {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_lines_round_trip() {
        for ev in [
            InputEvent::Key {
                scancode: 0x5B,
                extended: true,
                down: true,
            },
            InputEvent::Key {
                scancode: 0x4B,
                extended: true,
                down: false,
            },
            InputEvent::Key {
                scancode: 0x0F,
                extended: false,
                down: true,
            },
        ] {
            assert_eq!(parse(&format(&ev).unwrap()), Some(ev));
        }
        assert_eq!(parse("garbage"), None);
        assert_eq!(format(&InputEvent::ReleaseAll), None);
    }
}
