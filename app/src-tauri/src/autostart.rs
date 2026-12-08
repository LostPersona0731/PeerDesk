//! Start PeerDesk with Windows, the way Task Manager's "Startup apps" sees it.
//!
//! Two values named "PeerDesk" under the current user's key:
//! - `...\CurrentVersion\Run` holds the command. It is written once (by the
//!   installer, or at start-up when missing) and then kept, so the entry never
//!   drops out of Task Manager's list.
//! - `...\Explorer\StartupApproved\Run` is the on/off switch that Task Manager
//!   and Windows Settings flip: 12 bytes, an odd first byte meaning "off". A
//!   missing switch counts as on.
//!
//! The setting in the app flips the same switch, so the two always agree.
//! The uninstaller removes both values (see `installer-hooks.nsh`).

/// Passed by the `Run` entry, so the app starts in the tray.
pub const FLAG: &str = "--autostart";

#[cfg(windows)]
#[allow(unsafe_code)]
mod imp {
    use windows::{
        Win32::System::Registry::{
            HKEY_CURRENT_USER, REG_BINARY, REG_SZ, RRF_RT_REG_BINARY, RRF_RT_REG_SZ, RegGetValueW,
            RegSetKeyValueW,
        },
        core::{HSTRING, PCWSTR},
    };

    /// Where the entry lives. Tests point this at a scratch key.
    struct Keys {
        run: HSTRING,
        approved: HSTRING,
        name: HSTRING,
    }

    impl Keys {
        fn live() -> Self {
            Self {
                run: HSTRING::from("Software\\Microsoft\\Windows\\CurrentVersion\\Run"),
                approved: HSTRING::from(
                    "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\Run",
                ),
                name: HSTRING::from("PeerDesk"),
            }
        }
    }

    fn pcwstr(s: &HSTRING) -> PCWSTR {
        PCWSTR(s.as_ptr())
    }

    fn command() -> anyhow::Result<String> {
        let exe = std::env::current_exe()?;
        Ok(format!("\"{}\" {}", exe.display(), super::FLAG))
    }

    /// The command in the `Run` entry, if there is one.
    fn registered(k: &Keys) -> Option<String> {
        let mut buf = [0u16; 1024];
        let mut len = std::mem::size_of_val(&buf) as u32;
        // SAFETY: `buf` is valid for `len` bytes; the names are NUL-terminated.
        unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                pcwstr(&k.run),
                pcwstr(&k.name),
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

    fn register(k: &Keys, command: &str) -> anyhow::Result<()> {
        let value = HSTRING::from(command);
        let bytes = (value.len() + 1) * 2;
        // SAFETY: `value` is NUL-terminated and `bytes` long including the NUL.
        unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                pcwstr(&k.run),
                pcwstr(&k.name),
                REG_SZ.0,
                Some(value.as_ptr().cast()),
                bytes as u32,
            )
        }
        .ok()?;
        Ok(())
    }

    /// Task Manager's switch; `None` when nothing ever wrote one.
    fn switch(k: &Keys) -> Option<bool> {
        let mut buf = [0u8; 64];
        let mut len = buf.len() as u32;
        // SAFETY: `buf` is valid for `len` bytes; the names are NUL-terminated.
        unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                pcwstr(&k.approved),
                pcwstr(&k.name),
                RRF_RT_REG_BINARY,
                None,
                Some(buf.as_mut_ptr().cast()),
                Some(&raw mut len),
            )
        }
        .ok()
        .ok()?;
        (len > 0).then_some(buf[0] & 1 == 0)
    }

    fn write_switch(k: &Keys, value: &[u8]) -> anyhow::Result<()> {
        // SAFETY: `value` is valid for its length; the names are NUL-terminated.
        unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                pcwstr(&k.approved),
                pcwstr(&k.name),
                REG_BINARY.0,
                Some(value.as_ptr().cast()),
                value.len() as u32,
            )
        }
        .ok()?;
        Ok(())
    }

    /// The switch as Task Manager writes it: 2 for on; 3 for off, followed by
    /// when it was turned off.
    fn switch_value(on: bool, filetime: u64) -> [u8; 12] {
        let mut v = [0u8; 12];
        if on {
            v[0] = 2;
        } else {
            v[0] = 3;
            v[4..].copy_from_slice(&filetime.to_le_bytes());
        }
        v
    }

    /// Now as a Windows FILETIME: 100 ns steps since 1601.
    fn filetime_now() -> u64 {
        const UNIX_EPOCH_SECS: u64 = 11_644_473_600;
        let d = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default();
        (d.as_secs() + UNIX_EPOCH_SECS) * 10_000_000 + u64::from(d.subsec_nanos() / 100)
    }

    fn enabled_in(k: &Keys) -> bool {
        registered(k).is_some() && switch(k) != Some(false)
    }

    fn set_in(k: &Keys, on: bool, command: &str) -> anyhow::Result<()> {
        // Switch first: a new entry must never run before it is meant to.
        write_switch(k, &switch_value(on, filetime_now()))?;
        if registered(k).as_deref() != Some(command) {
            register(k, command)?;
        }
        Ok(())
    }

    /// List the app in Task Manager if it is not yet (switched off), and
    /// point the entry at this executable, which an update may have moved.
    fn refresh_in(k: &Keys, command: &str) -> anyhow::Result<()> {
        match registered(k) {
            Some(cur) if cur == command => Ok(()),
            Some(_) => register(k, command),
            None => set_in(k, false, command),
        }
    }

    pub fn enabled() -> bool {
        enabled_in(&Keys::live())
    }

    pub fn set(on: bool) -> anyhow::Result<()> {
        set_in(&Keys::live(), on, &command()?)
    }

    pub fn refresh() {
        // A development build, or an extra test copy (PEERDESK_INSTANCE, see
        // lib.rs), must not take over the installed app's entry.
        if cfg!(debug_assertions) || std::env::var_os("PEERDESK_INSTANCE").is_some() {
            return;
        }
        if let Err(e) = command().and_then(|c| refresh_in(&Keys::live(), &c)) {
            tracing::warn!("autostart refresh failed: {e:#}");
        }
    }

    #[cfg(test)]
    mod tests {
        use windows::Win32::System::Registry::{RegDeleteKeyValueW, RegDeleteTreeW};

        use super::*;

        /// Both values under a throwaway key of our own, never the real ones.
        struct Scratch {
            root: HSTRING,
            keys: Keys,
        }

        impl Scratch {
            fn new(test: &str) -> Self {
                let root = format!("Software\\PeerDesk-test-{}-{test}", std::process::id());
                Self {
                    keys: Keys {
                        run: HSTRING::from(format!("{root}\\Run")),
                        approved: HSTRING::from(format!("{root}\\StartupApproved\\Run")),
                        name: HSTRING::from("PeerDesk"),
                    },
                    root: HSTRING::from(root),
                }
            }
        }

        impl Drop for Scratch {
            fn drop(&mut self) {
                // SAFETY: NUL-terminated name of our own scratch key.
                let _ = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, pcwstr(&self.root)) };
            }
        }

        const OLD: &str = r#""C:\Old\PeerDesk.exe" --autostart"#;
        const NEW: &str = r#""C:\New\PeerDesk.exe" --autostart"#;

        #[test]
        fn switching_off_keeps_the_entry() {
            let s = Scratch::new("switch");
            let k = &s.keys;
            assert!(!enabled_in(k));

            // First start: listed in Task Manager, but off.
            refresh_in(k, OLD).unwrap();
            assert_eq!(registered(k).as_deref(), Some(OLD));
            assert_eq!(switch(k), Some(false));
            assert!(!enabled_in(k));

            set_in(k, true, OLD).unwrap();
            assert!(enabled_in(k));
            set_in(k, false, OLD).unwrap();
            assert!(!enabled_in(k));
            assert_eq!(registered(k).as_deref(), Some(OLD));

            // Moved install: the command follows, the switch stays.
            set_in(k, true, OLD).unwrap();
            refresh_in(k, NEW).unwrap();
            assert_eq!(registered(k).as_deref(), Some(NEW));
            assert!(enabled_in(k));

            // Task Manager also writes 6 (on) and 7 (off).
            write_switch(k, &[7, 0, 0, 0, 1, 2, 3, 4, 5, 6, 7, 8]).unwrap();
            assert!(!enabled_in(k));
            write_switch(k, &[6, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]).unwrap();
            assert!(enabled_in(k));

            // An entry from an older version, never touched in Task Manager,
            // has no switch: it is on.
            // SAFETY: NUL-terminated names under our own scratch key.
            unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, pcwstr(&k.approved), pcwstr(&k.name)) }
                .ok()
                .unwrap();
            assert_eq!(switch(k), None);
            assert!(enabled_in(k));
            refresh_in(k, NEW).unwrap();
            assert!(enabled_in(k));
        }

        #[test]
        fn switch_value_matches_task_manager() {
            assert_eq!(switch_value(true, 42), [2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
            let off = switch_value(false, 0x0102_0304_0506_0708);
            assert_eq!(off[..4], [3, 0, 0, 0]);
            assert_eq!(off[4..], 0x0102_0304_0506_0708_u64.to_le_bytes());
            // Later than 2026-01-01: the clock conversion is in the right era.
            assert!(filetime_now() > 134_116_992_000_000_000);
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
