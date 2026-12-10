//! Updating by itself (Settings → About → "Update automatically", on by
//! default).
//!
//! A minute after start-up, and then every six hours, PeerDesk asks the
//! release server for a newer version and downloads it; the updater plugin
//! checks its signature. It installs once PeerDesk is not in use (see
//! [`quiet`]), never during a connection. The installer runs silently and
//! starts PeerDesk again; a note left for that start ([`Note`]) puts the
//! window back the way it was (lib.rs, start-up), and the "what's new"
//! dialog waits in it for the next time the window opens (`update.ts`).
//! Quitting PeerDesk installs a downloaded update too, without starting it
//! again.
//!
//! With the switch off this does nothing, and the start-up check in
//! `update.ts` asks before installing, as before.

use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, WebviewWindow};
use tauri_plugin_updater::{Update, UpdaterExt};
use tokio::sync::Notify;

use crate::core::Core;

/// The first look, once start-up and a connection someone may be waiting
/// for have had their turn.
const FIRST_CHECK: Duration = Duration::from_secs(60);
/// Then this often.
const CHECK_EVERY: Duration = Duration::from_secs(6 * 60 * 60);
/// Again after a failed check, download or install (offline, server down).
const RETRY: Duration = Duration::from_secs(60 * 60);
/// How often a downloaded update looks for a quiet moment.
const POLL: Duration = Duration::from_secs(30);
/// With the window open: nobody has touched the computer for this long.
const AWAY: Duration = Duration::from_secs(10 * 60);
/// The release server answers within this; the download may take longer.
const CHECK_TIMEOUT: Duration = Duration::from_secs(30);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(30 * 60);
/// A note is for the start right after the update, not a later one.
const NOTE_FRESH: Duration = Duration::from_secs(10 * 60);

/// Development builds and extra test copies (PEERDESK_INSTANCE, see lib.rs)
/// never install anything: the installer would replace the installed app.
pub fn allowed() -> bool {
    !cfg!(debug_assertions) && std::env::var_os("PEERDESK_INSTANCE").is_none()
}

/// How the main window is: when an update begins, and so at the start right
/// after it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WindowState {
    Shown,
    Minimized,
    /// Closed to the notification area.
    Hidden,
}

impl WindowState {
    /// Put the main window this way at start-up. It is created hidden
    /// (tauri.conf.json), so starting in the tray never shows it for a
    /// moment.
    pub fn apply(self, w: &WebviewWindow) {
        let _ = match self {
            Self::Shown => w.show(),
            Self::Minimized => {
                // tao hides a hidden window again after minimizing it, and
                // its show would then take the focus. So: minimize (tao
                // keeps track of that), show it minimized without taking
                // the focus, then let tao know it is shown; showing a
                // window already shown does nothing.
                let _ = w.minimize();
                show_minimized(w);
                w.show()
            }
            Self::Hidden => Ok(()),
        };
    }
}

/// Show a window minimized on the taskbar, leaving the focus where it is.
#[cfg(windows)]
#[allow(unsafe_code)]
fn show_minimized(w: &WebviewWindow) {
    use windows::Win32::{
        Foundation::HWND,
        UI::WindowsAndMessaging::{SW_SHOWMINNOACTIVE, ShowWindow},
    };
    let Ok(hwnd) = w.hwnd() else { return };
    // SAFETY: a live top-level window handle owned by this process.
    let _ = unsafe { ShowWindow(HWND(hwnd.0), SW_SHOWMINNOACTIVE) };
}

#[cfg(not(windows))]
fn show_minimized(_w: &WebviewWindow) {}

/// Not in use: no connection and no request waiting, and the window closed,
/// minimized, or left alone for a while.
fn quiet(busy: bool, window: WindowState, away: Duration) -> bool {
    !busy && (window != WindowState::Shown || away >= AWAY)
}

/// Left for the start right after an update from here.
#[derive(Debug, Serialize, Deserialize)]
struct Note {
    version: String,
    window: WindowState,
    /// Unix time, seconds.
    at: u64,
}

impl Note {
    /// Written moments ago by the copy that installed this version.
    fn fits(&self, version: &str, now: u64) -> bool {
        self.version == version && now.saturating_sub(self.at) <= NOTE_FRESH.as_secs()
    }
}

/// A newer version, downloaded and checked.
struct Ready {
    update: Update,
    bytes: Vec<u8>,
}

/// What "Check for updates" on the About page found.
#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Found {
    /// This is the latest version.
    Latest,
    /// A newer one is out; the background loop downloads it now.
    New { version: String },
    /// A newer one is downloaded already and waits for a quiet moment.
    Waiting { version: String },
}

pub struct AutoUpdate {
    ready: Mutex<Option<Ready>>,
    /// The switch was turned on or off, or "Check for updates" found a newer
    /// version.
    wake: Notify,
    /// This start is the one right after an update from here: the window
    /// as it was then.
    after_update: Option<WindowState>,
}

impl AutoUpdate {
    /// At start-up, once [`Core`] is in place: reads the note of an update
    /// that just finished, then looks for the next one.
    pub fn start(app: &AppHandle) -> Arc<Self> {
        let me = Arc::new(Self {
            ready: Mutex::new(None),
            wake: Notify::new(),
            after_update: read_note(app),
        });
        if allowed() {
            let (me, app) = (me.clone(), app.clone());
            tauri::async_runtime::spawn(async move { me.run(&app).await });
        }
        me
    }

    /// The switch was turned on or off, or "Check for updates" found a newer
    /// version: look again now.
    pub fn wake(&self) {
        self.wake.notify_one();
    }

    /// Right after an update from here: how the window was before it.
    pub fn after_update(&self) -> Option<WindowState> {
        self.after_update
    }

    /// The version downloaded and waiting for a quiet moment.
    pub fn ready(&self) -> Option<String> {
        let ready = self.ready.lock().unwrap();
        ready.as_ref().map(|r| r.update.version.clone())
    }

    /// "Check for updates" on the About page, while this copy updates
    /// itself: ask the release server now instead of at the next look. A
    /// newer version is then fetched by the background loop, woken for it,
    /// so it downloads and installs the usual way.
    pub async fn check_now(&self, app: &AppHandle) -> Result<Found> {
        if let Some(version) = self.ready() {
            return Ok(Found::Waiting { version });
        }
        let updater = app.updater_builder().timeout(CHECK_TIMEOUT).build()?;
        let Some(update) = updater.check().await? else {
            return Ok(Found::Latest);
        };
        self.wake();
        Ok(Found::New {
            version: update.version,
        })
    }

    async fn run(&self, app: &AppHandle) {
        let core = app.state::<Arc<Core>>().inner().clone();
        let mut wait = Some(FIRST_CHECK);
        loop {
            self.pause(wait).await;
            if !enabled(&core) {
                // Until the switch is turned on again.
                wait = None;
                continue;
            }
            wait = Some(match self.fetch(app, &core).await {
                Ok(true) => {
                    self.install_when_quiet(app, &core).await;
                    RETRY
                }
                Ok(false) => CHECK_EVERY,
                Err(e) => {
                    tracing::warn!("update check failed: {e:#}");
                    RETRY
                }
            });
        }
    }

    /// Wait this long (None: for good), or until the switch changes.
    async fn pause(&self, wait: Option<Duration>) {
        match wait {
            Some(wait) => {
                let _ = tokio::time::timeout(wait, self.wake.notified()).await;
            }
            None => self.wake.notified().await,
        }
    }

    /// Look for a newer version and download it; true when one is ready.
    async fn fetch(&self, app: &AppHandle, core: &Core) -> Result<bool> {
        let updater = app
            .updater_builder()
            // Silently: the configured mode shows the installer's progress.
            .installer_arg("/S")
            .timeout(CHECK_TIMEOUT)
            .build()?;
        let Some(mut update) = updater.check().await? else {
            return Ok(false);
        };
        // The bandwidth belongs to the connection.
        while core.busy() {
            self.pause(Some(POLL)).await;
            if !enabled(core) {
                return Ok(false);
            }
        }
        tracing::info!("downloading PeerDesk {}", update.version);
        update.timeout = Some(DOWNLOAD_TIMEOUT);
        let bytes = update.download(|_, _| {}, || {}).await?;
        let version = update.version.clone();
        *self.ready.lock().unwrap() = Some(Ready { update, bytes });
        let _ = app.emit("update-ready", Some(version));
        Ok(true)
    }

    /// Install at the first quiet moment. Returns when the switch was turned
    /// off or installing failed; the download is dropped then.
    async fn install_when_quiet(&self, app: &AppHandle, core: &Core) {
        loop {
            self.pause(Some(POLL)).await;
            if !enabled(core) {
                break;
            }
            let window = window_state(app);
            if !quiet(core.busy(), window, user_away()) {
                continue;
            }
            if let Err(e) = self.install(app, Some(window)) {
                tracing::warn!("update install failed: {e:#}");
                break;
            }
        }
        self.ready.lock().unwrap().take();
        let _ = app.emit("update-ready", None::<String>);
    }

    /// "Install now" on the About page.
    pub fn install_now(&self, app: &AppHandle, core: &Core) -> Result<()> {
        ensure!(!core.busy(), "close the connection first");
        self.install(app, Some(WindowState::Shown))
    }

    /// Quitting: a downloaded update goes in on the way out, and PeerDesk
    /// stays closed.
    pub fn install_on_quit(&self, app: &AppHandle, core: &Core) {
        if !enabled(core) || self.ready().is_none() {
            return;
        }
        if let Err(e) = self.install(app, None) {
            tracing::warn!("update install failed: {e:#}");
        }
    }

    /// Run the installer of the downloaded update. `window`: start PeerDesk
    /// again afterwards, the window like this; None: only install. On
    /// Windows the installer takes over and PeerDesk ends here; elsewhere it
    /// restarts once installed.
    fn install(&self, app: &AppHandle, window: Option<WindowState>) -> Result<()> {
        let Ready { update, bytes } = self
            .ready
            .lock()
            .unwrap()
            .take()
            .context("no update is waiting")?;
        if let Some(window) = window {
            let note = Note {
                version: update.version.clone(),
                window,
                at: unix_now(),
            };
            std::fs::write(note_path(), serde_json::to_vec(&note)?)?;
        }
        tracing::info!("installing PeerDesk {}", update.version);
        let update = update.restart_after_install(window.is_some());
        if let Err(e) = update.install(&bytes) {
            let _ = std::fs::remove_file(note_path());
            return Err(e.into());
        }
        if window.is_some() {
            app.restart();
        }
        Ok(())
    }
}

fn enabled(core: &Core) -> bool {
    core.settings.lock().unwrap().auto_update
}

fn window_state(app: &AppHandle) -> WindowState {
    let Some(w) = app.get_webview_window("main") else {
        return WindowState::Hidden;
    };
    if !w.is_visible().unwrap_or(true) {
        WindowState::Hidden
    } else if w.is_minimized().unwrap_or(false) {
        WindowState::Minimized
    } else {
        WindowState::Shown
    }
}

fn note_path() -> PathBuf {
    peerdesk_net::identity::default_config_dir().join("update-note.json")
}

/// The start right after an update from here: how the window was before it.
fn read_note(app: &AppHandle) -> Option<WindowState> {
    let path = note_path();
    let bytes = std::fs::read(&path).ok()?;
    let _ = std::fs::remove_file(&path);
    let note: Note = serde_json::from_slice(&bytes).ok()?;
    let version = app.package_info().version.to_string();
    note.fits(&version, unix_now()).then_some(note.window)
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Time since the last keyboard or mouse input on this computer.
#[cfg(windows)]
#[allow(unsafe_code)]
fn user_away() -> Duration {
    use windows::Win32::{
        System::SystemInformation::GetTickCount,
        UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO},
    };
    let mut info = LASTINPUTINFO {
        cbSize: size_of::<LASTINPUTINFO>() as u32,
        dwTime: 0,
    };
    // SAFETY: `info` is a LASTINPUTINFO with its size filled in.
    if !unsafe { GetLastInputInfo(&mut info) }.as_bool() {
        return Duration::ZERO;
    }
    // SAFETY: no arguments. Both are milliseconds since start-up that wrap
    // after 49 days, hence the wrapping subtraction.
    let now = unsafe { GetTickCount() };
    Duration::from_millis(u64::from(now.wrapping_sub(info.dwTime)))
}

#[cfg(not(windows))]
fn user_away() -> Duration {
    Duration::ZERO
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installs_only_while_not_in_use() {
        let (moment, long) = (Duration::from_secs(5), AWAY);
        // Window closed or minimized: right away, unless connected.
        assert!(quiet(false, WindowState::Hidden, moment));
        assert!(quiet(false, WindowState::Minimized, moment));
        assert!(!quiet(true, WindowState::Hidden, long));
        assert!(!quiet(true, WindowState::Minimized, long));
        // Window open: once nobody has touched the computer for a while.
        assert!(!quiet(false, WindowState::Shown, moment));
        assert!(quiet(false, WindowState::Shown, long));
        assert!(!quiet(true, WindowState::Shown, long));
    }

    #[test]
    fn note_only_for_the_start_right_after() {
        let note = Note {
            version: "0.7.0".into(),
            window: WindowState::Hidden,
            at: 1_000,
        };
        assert!(note.fits("0.7.0", 1_060));
        // The update did not go through, or this is a later start.
        assert!(!note.fits("0.6.2", 1_060));
        assert!(!note.fits("0.7.0", 1_000 + NOTE_FRESH.as_secs() + 1));

        let json = serde_json::to_string(&note).unwrap();
        assert_eq!(json, r#"{"version":"0.7.0","window":"hidden","at":1000}"#);
        let back: Note = serde_json::from_str(&json).unwrap();
        assert_eq!(back.window, WindowState::Hidden);
    }
}
