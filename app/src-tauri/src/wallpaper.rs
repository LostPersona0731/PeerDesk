//! While someone watches this screen, the desktop picture goes away: a plain
//! background is sharper in the stream and costs less data.
//!
//! Only the picture Windows holds in memory for this sign-in changes
//! (`SystemParametersInfoW` without `SPIF_UPDATEINIFILE`); the saved setting
//! is never written, so signing out and in brings the picture back whatever
//! happens here. While it is hidden, a marker file remembers it, and a
//! PeerDesk that died puts it back at its next start. A picture that can't be
//! put back right away (on a network share that is offline, say) is tried
//! again for a while.
//!
//! All the work happens on one thread, in the order asked: it decodes
//! pictures and asks Explorer, which can take a while.
#![cfg_attr(not(windows), allow(dead_code))]

pub use imp::{hide, restore, restore_leftover, settle};

/// What was on the desktop before it was hidden; paths as UTF-16.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct Original {
    /// The picture Windows showed (its setting in memory).
    shown: Vec<u16>,
    /// Windows' saved setting then (`HKCU\Control Panel\Desktop\WallPaper`).
    saved: Vec<u16>,
}

/// Why a picture is on the desktop again in the middle of a session.
#[derive(Debug, PartialEq, Eq)]
enum Back {
    /// The person chose another background meanwhile: theirs stays.
    Chosen,
    /// Windows showed it again by itself (Explorer restarted, another
    /// virtual desktop ...): hide it again.
    Reapplied,
}

fn why_back(o: &Original, saved_now: &[u16]) -> Back {
    if saved_now == o.saved {
        Back::Reapplied
    } else {
        Back::Chosen
    }
}

/// The picture to put back, given what Windows shows and has saved now.
fn to_restore(o: &Original, shown_now: &[u16], saved_now: &[u16]) -> Option<Vec<u16>> {
    if !shown_now.is_empty() {
        return None; // a picture is back already
    }
    // A saved setting that moved on is the person's newer choice (empty: a
    // plain colour).
    let target = if saved_now == o.saved {
        &o.shown
    } else {
        saved_now
    };
    (!target.is_empty()).then(|| target.to_vec())
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod imp {
    use std::{
        ffi::OsString,
        os::windows::ffi::OsStringExt,
        path::PathBuf,
        sync::{OnceLock, mpsc},
        time::{Duration, Instant},
    };

    use tokio::sync::oneshot;
    use windows::{
        Win32::{
            System::{
                Com::{
                    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
                    CoTaskMemFree,
                },
                Registry::{
                    HKEY_CURRENT_USER, RRF_NOEXPAND, RRF_RT_REG_DWORD, RRF_RT_REG_EXPAND_SZ,
                    RRF_RT_REG_SZ, RegGetValueW,
                },
            },
            UI::{
                Shell::{
                    DSS_SLIDESHOW, DesktopWallpaper, FOLDERID_LocalAppData, IDesktopWallpaper,
                    KF_FLAG_DEFAULT, SHGetKnownFolderPath,
                },
                WindowsAndMessaging::{
                    SPI_GETDESKWALLPAPER, SPI_SETDESKWALLPAPER,
                    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
                },
            },
        },
        core::{PCWSTR, w},
    };

    use super::{Back, Original, to_restore, why_back};

    enum Cmd {
        Hide,
        /// The sender hears when the picture is back (or nothing was hidden).
        Restore(oneshot::Sender<()>),
        Leftover,
    }

    /// How often a hidden picture is looked at again, and a picture that
    /// could not be put back is tried again.
    const WATCH: Duration = Duration::from_secs(2);
    /// More reappearances than this in a minute: something keeps putting
    /// the picture back, so it stays.
    const MAX_AGAIN: usize = 5;
    /// How long a picture that won't go back is tried again before the next
    /// start has to.
    const RETRY_FOR: Duration = Duration::from_secs(10 * 60);

    static WORKER: OnceLock<mpsc::Sender<Cmd>> = OnceLock::new();

    fn send(cmd: Cmd) {
        let tx = WORKER.get_or_init(|| {
            let (tx, rx) = mpsc::channel();
            if let Err(e) = std::thread::Builder::new()
                .name("wallpaper".into())
                .spawn(move || run(rx))
            {
                tracing::warn!("wallpaper thread: {e}");
            }
            tx
        });
        let _ = tx.send(cmd);
    }

    /// Hide the picture until `restore`.
    pub fn hide() {
        send(Cmd::Hide);
    }

    /// Put the picture back; the receiver hears when it is back.
    pub fn restore() -> oneshot::Receiver<()> {
        let (tx, rx) = oneshot::channel();
        send(Cmd::Restore(tx));
        rx
    }

    /// At start-up: put back a picture an earlier run left hidden.
    pub fn restore_leftover() {
        if marker().exists() {
            send(Cmd::Leftover);
        }
    }

    /// Before quitting: put back a picture still hidden, after whatever was
    /// asked before. Ready at once when nothing was ever hidden.
    pub fn settle() -> oneshot::Receiver<()> {
        if WORKER.get().is_some() {
            return restore();
        }
        let (tx, rx) = oneshot::channel();
        let _ = tx.send(());
        rx
    }

    fn run(rx: mpsc::Receiver<Cmd>) {
        // SAFETY: COM for this thread, which only reads the wallpaper
        // state through IDesktopWallpaper.
        let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
        let mut hidden: Option<Original> = None;
        let mut again: Vec<Instant> = Vec::new();
        // A picture that did not go back yet, and since when it is tried.
        let mut owed: Option<(Original, Instant)> = None;
        loop {
            let cmd = if hidden.is_some() || owed.is_some() {
                match rx.recv_timeout(WATCH) {
                    Ok(c) => Some(c),
                    Err(mpsc::RecvTimeoutError::Timeout) => None,
                    Err(mpsc::RecvTimeoutError::Disconnected) => return,
                }
            } else {
                match rx.recv() {
                    Ok(c) => Some(c),
                    Err(_) => return,
                }
            };
            match cmd {
                None => {
                    watch(&mut hidden, &mut again);
                    retry(&mut owed);
                }
                Some(Cmd::Hide) => {
                    if hidden.is_none() {
                        // Still hidden: `begin` takes it over from the marker.
                        owed = None;
                        hidden = begin(com);
                        again.clear();
                    }
                }
                Some(Cmd::Restore(done)) => {
                    if let Some(o) = hidden.take() {
                        owe(&mut owed, o);
                    }
                    let _ = done.send(());
                }
                Some(Cmd::Leftover) => {
                    if hidden.is_none()
                        && owed.is_none()
                        && let Some(o) = read_marker()
                    {
                        owe(&mut owed, o);
                    }
                }
            }
        }
    }

    /// Put `o` back, or keep trying.
    fn owe(owed: &mut Option<(Original, Instant)>, o: Original) {
        if put_back(&o) == Outcome::Later {
            tracing::warn!("wallpaper not put back yet; trying again");
            *owed = Some((o, Instant::now()));
        }
    }

    fn retry(owed: &mut Option<(Original, Instant)>) {
        let Some((o, since)) = owed.as_ref() else {
            return;
        };
        if put_back(o) == Outcome::Done {
            *owed = None;
        } else if since.elapsed() > RETRY_FOR {
            // The marker stays: the next start tries again.
            tracing::warn!("wallpaper still not back; trying again at the next start");
            *owed = None;
        }
    }

    fn begin(com: bool) -> Option<Original> {
        // A run that died while hiding left it hidden: it is still ours.
        if let Some(o) = read_marker() {
            if shown().is_empty() {
                return Some(o);
            }
            remove_marker();
        }
        let shown = shown();
        if shown.is_empty() {
            return None; // a plain background already
        }
        if let Some(why) = unsupported(com) {
            tracing::info!("wallpaper left as it is: {why}");
            return None;
        }
        let o = Original {
            shown,
            saved: saved(),
        };
        if let Err(e) = write_marker(&o) {
            tracing::warn!("wallpaper not hidden: no marker: {e}");
            return None;
        }
        if let Err(e) = set(&[]) {
            tracing::warn!("hiding the wallpaper: {e}");
            remove_marker();
            return None;
        }
        tracing::info!("wallpaper hidden");
        Some(o)
    }

    /// Why this background can't be hidden and put back as it was.
    fn unsupported(com: bool) -> Option<&'static str> {
        // Not documented, but what Settings writes.
        match background_type() {
            Some(2) => return Some("slideshow"),
            Some(3) => return Some("Windows Spotlight"),
            _ => {}
        }
        if !com {
            return Some("no COM");
        }
        // SAFETY: COM is started on this thread (`run`), and the object and
        // its string stay on it; the string goes back to the COM allocator.
        unsafe {
            let dw: IDesktopWallpaper = match CoCreateInstance(&DesktopWallpaper, None, CLSCTX_ALL)
            {
                Ok(d) => d,
                Err(e) => {
                    tracing::debug!("desktop wallpaper: {e}");
                    return Some("Explorer did not answer");
                }
            };
            if dw.GetStatus().is_ok_and(|s| s.0 & DSS_SLIDESHOW.0 != 0) {
                return Some("slideshow");
            }
            // One picture on every screen comes back as its path; a
            // different one per screen (or a slideshow) as nothing.
            match dw.GetWallpaper(PCWSTR::null()) {
                Ok(p) if !p.is_null() => {
                    let one = !p.as_wide().is_empty();
                    CoTaskMemFree(Some(p.0 as *const _));
                    (!one).then_some("a different picture on each screen")
                }
                Ok(_) => Some("a different picture on each screen"),
                Err(e) => {
                    tracing::debug!("desktop wallpaper: {e}");
                    Some("Explorer did not answer")
                }
            }
        }
    }

    fn watch(hidden: &mut Option<Original>, again: &mut Vec<Instant>) {
        let Some(o) = hidden.as_mut() else { return };
        let now = shown();
        if now.is_empty() {
            return;
        }
        match why_back(o, &saved()) {
            Back::Chosen => {
                tracing::info!("a new background was chosen; it stays");
                remove_marker();
                *hidden = None;
            }
            Back::Reapplied => {
                again.retain(|t| t.elapsed() < Duration::from_secs(60));
                if again.len() >= MAX_AGAIN {
                    tracing::info!("the wallpaper keeps coming back; it stays");
                    remove_marker();
                    *hidden = None;
                    return;
                }
                again.push(Instant::now());
                // This one (another virtual desktop's, say) is the one to
                // put back at the end.
                o.shown = now;
                if let Err(e) = write_marker(o) {
                    tracing::warn!("wallpaper marker: {e}");
                }
                if let Err(e) = set(&[]) {
                    tracing::warn!("hiding the wallpaper again: {e}");
                }
            }
        }
    }

    #[derive(Debug, PartialEq, Eq)]
    enum Outcome {
        /// Back, or nothing to put back any more: the marker is gone.
        Done,
        /// Windows could not show it now (the file is out of reach, say).
        Later,
    }

    fn put_back(o: &Original) -> Outcome {
        let saved = saved();
        let Some(target) = to_restore(o, &shown(), &saved) else {
            remove_marker();
            return Outcome::Done;
        };
        // The picture may be gone meanwhile; the saved one is next best.
        let mut paths = vec![target];
        if !saved.is_empty() && saved != paths[0] {
            paths.push(saved);
        }
        for path in &paths {
            match set(path) {
                Ok(()) if !shown().is_empty() => {
                    remove_marker();
                    tracing::info!("wallpaper back");
                    return Outcome::Done;
                }
                r => tracing::debug!(
                    "wallpaper not put back from {:?}: {r:?}",
                    OsString::from_wide(path)
                ),
            }
        }
        Outcome::Later
    }

    /// The picture Windows shows now; empty: a plain background.
    fn shown() -> Vec<u16> {
        let mut buf = [0u16; 1024];
        // SAFETY: `buf` holds `buf.len()` characters.
        let ok = unsafe {
            SystemParametersInfoW(
                SPI_GETDESKWALLPAPER,
                buf.len() as u32,
                Some(buf.as_mut_ptr().cast()),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            )
        }
        .is_ok();
        if ok { until_nul(&buf) } else { Vec::new() }
    }

    /// Show `path` (empty: no picture) for this sign-in only. Without
    /// SPIF_UPDATEINIFILE Windows' saved setting stays as it is.
    fn set(path: &[u16]) -> windows::core::Result<()> {
        let mut s: Vec<u16> = path.iter().copied().chain([0]).collect();
        // SAFETY: `s` is NUL-terminated and outlives the call.
        unsafe {
            SystemParametersInfoW(
                SPI_SETDESKWALLPAPER,
                0,
                Some(s.as_mut_ptr().cast()),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            )
        }
    }

    /// Windows' saved wallpaper setting as written (`%` variables kept).
    fn saved() -> Vec<u16> {
        let (key, name) = (w!("Control Panel\\Desktop"), w!("WallPaper"));
        let flags = RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ | RRF_NOEXPAND;
        let mut len = 0u32;
        // SAFETY: a size query, no data pointer.
        if unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                key,
                name,
                flags,
                None,
                None,
                Some(&raw mut len),
            )
        }
        .is_err()
        {
            return Vec::new();
        }
        let mut buf = vec![0u16; (len as usize).div_ceil(2)];
        let mut len = (buf.len() * 2) as u32;
        // SAFETY: `buf` holds `len` bytes.
        let ok = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                key,
                name,
                flags,
                None,
                Some(buf.as_mut_ptr().cast()),
                Some(&raw mut len),
            )
        }
        .is_ok();
        if ok { until_nul(&buf) } else { Vec::new() }
    }

    /// The kind of background Settings chose; not documented: 0 picture,
    /// 1 colour, 2 slideshow, 3 Windows Spotlight. Often missing.
    fn background_type() -> Option<u32> {
        let mut value = 0u32;
        let mut len = size_of::<u32>() as u32;
        // SAFETY: the out pointers are valid for a DWORD of `len` bytes.
        unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Wallpapers"),
                w!("BackgroundType"),
                RRF_RT_REG_DWORD,
                None,
                Some((&raw mut value).cast()),
                Some(&raw mut len),
            )
        }
        .is_ok()
        .then_some(value)
    }

    fn until_nul(s: &[u16]) -> Vec<u16> {
        s.iter().copied().take_while(|&c| c != 0).collect()
    }

    /// Kept per Windows user, not per PeerDesk profile: the picture belongs
    /// to the sign-in, and a test copy with its own LOCALAPPDATA
    /// (PEERDESK_INSTANCE) that died is put right by whichever PeerDesk
    /// starts next.
    fn marker() -> PathBuf {
        local_app_data()
            .map(|d| d.join("PeerDesk"))
            .unwrap_or_else(peerdesk_net::identity::default_data_dir)
            .join("wallpaper.json")
    }

    /// The user's local app data folder, whatever LOCALAPPDATA says.
    fn local_app_data() -> Option<PathBuf> {
        // SAFETY: the string Windows hands over is copied, then freed with
        // the COM allocator as documented.
        unsafe {
            let p = SHGetKnownFolderPath(&FOLDERID_LocalAppData, KF_FLAG_DEFAULT, None).ok()?;
            let dir = PathBuf::from(OsString::from_wide(p.as_wide()));
            CoTaskMemFree(Some(p.0 as *const _));
            Some(dir)
        }
    }

    fn read_marker() -> Option<Original> {
        serde_json::from_slice(&std::fs::read(marker()).ok()?).ok()
    }

    fn write_marker(o: &Original) -> std::io::Result<()> {
        let p = marker();
        if let Some(dir) = p.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = p.with_extension("tmp");
        std::fs::write(&tmp, serde_json::to_vec(o)?)?;
        std::fs::rename(tmp, p)
    }

    fn remove_marker() {
        let _ = std::fs::remove_file(marker());
    }
}

#[cfg(not(windows))]
mod imp {
    pub fn hide() {}

    pub fn restore() -> tokio::sync::oneshot::Receiver<()> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let _ = tx.send(());
        rx
    }

    pub fn settle() -> tokio::sync::oneshot::Receiver<()> {
        restore()
    }

    pub fn restore_leftover() {}
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    #[test]
    fn puts_back_what_was_shown() {
        let o = Original {
            shown: wide(r"C:\Pictures\sea.jpg"),
            saved: wide(r"C:\Pictures\sea.jpg"),
        };
        let none = [];
        // Still hidden, nothing changed: the picture from before.
        assert_eq!(to_restore(&o, &none, &o.saved), Some(o.shown.clone()));
        // A picture is back already (chosen or by Windows): left alone.
        assert_eq!(to_restore(&o, &wide(r"C:\x.jpg"), &o.saved), None);
        // A plain colour was chosen meanwhile: nothing to put back.
        assert_eq!(to_restore(&o, &none, &none), None);
        // Another picture was saved meanwhile: that one.
        let other = wide(r"C:\Pictures\hill.jpg");
        assert_eq!(to_restore(&o, &none, &other), Some(other.clone()));
        // Nothing to show from before either.
        let empty = Original {
            shown: Vec::new(),
            saved: Vec::new(),
        };
        assert_eq!(to_restore(&empty, &none, &none), None);
    }

    #[test]
    fn a_picture_back_mid_session_is_hidden_again_unless_chosen() {
        let o = Original {
            shown: wide(r"C:\Users\a\AppData\Roaming\Microsoft\Windows\Themes\TranscodedWallpaper"),
            saved: wide(r"C:\Pictures\sea.jpg"),
        };
        assert_eq!(why_back(&o, &o.saved), Back::Reapplied);
        assert_eq!(why_back(&o, &wide(r"C:\Pictures\hill.jpg")), Back::Chosen);
        assert_eq!(why_back(&o, &[]), Back::Chosen);
    }
}
