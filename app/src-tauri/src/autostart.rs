//! Start PeerDesk with Windows: a value under the current user's `Run` key.
//!
//! The registry entry is the only state; there is no copy in the settings
//! file that could go out of sync. The uninstaller removes the value
//! (see `installer-hooks.nsh`).

/// Passed by the `Run` entry, so the app starts minimized.
pub const FLAG: &str = "--autostart";

#[cfg(windows)]
#[allow(unsafe_code)]
mod imp {
    use windows::{
        Win32::System::Registry::{
            HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW,
            RegSetKeyValueW,
        },
        core::{HSTRING, PCWSTR, w},
    };

    const KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
    const NAME: PCWSTR = w!("PeerDesk");

    fn command() -> anyhow::Result<String> {
        let exe = std::env::current_exe()?;
        Ok(format!("\"{}\" {}", exe.display(), super::FLAG))
    }

    fn current() -> Option<String> {
        let mut buf = [0u16; 1024];
        let mut len = std::mem::size_of_val(&buf) as u32;
        // SAFETY: `buf` is valid for `len` bytes.
        unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                KEY,
                NAME,
                RRF_RT_REG_SZ,
                None,
                Some(buf.as_mut_ptr().cast()),
                Some(&raw mut len),
            )
        }
        .ok()
        .ok()?;
        let chars = (len as usize / 2).saturating_sub(1);
        Some(String::from_utf16_lossy(&buf[..chars.min(buf.len())]))
    }

    pub fn enabled() -> bool {
        current().is_some()
    }

    pub fn set(on: bool) -> anyhow::Result<()> {
        if on {
            let value = HSTRING::from(command()?);
            let bytes = (value.len() + 1) * 2;
            // SAFETY: `value` is NUL-terminated and `bytes` long including the NUL.
            unsafe {
                RegSetKeyValueW(
                    HKEY_CURRENT_USER,
                    KEY,
                    NAME,
                    REG_SZ.0,
                    Some(value.as_ptr().cast()),
                    bytes as u32,
                )
            }
            .ok()?;
        } else if enabled() {
            // SAFETY: constant, NUL-terminated key and value names.
            unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, KEY, NAME) }.ok()?;
        }
        Ok(())
    }

    /// Point an existing entry at this executable (the install may have moved).
    pub fn refresh() {
        if let (Some(cur), Ok(want)) = (current(), command())
            && cur != want
            && let Err(e) = set(true)
        {
            tracing::warn!("autostart refresh failed: {e:#}");
        }
    }
}

#[cfg(not(windows))]
mod imp {
    pub fn enabled() -> bool {
        false
    }
    pub fn set(_on: bool) -> anyhow::Result<()> {
        anyhow::bail!("start with the system is only supported on Windows")
    }
    pub fn refresh() {}
}

pub use imp::{enabled, refresh, set};

/// Whether this process was started by the `Run` entry.
pub fn launched_at_login() -> bool {
    std::env::args().any(|a| a == FLAG)
}
