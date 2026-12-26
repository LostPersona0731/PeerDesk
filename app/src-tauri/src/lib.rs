mod admin;
mod autostart;
mod autoupdate;
#[cfg(windows)]
mod awake;
mod core;
mod filesclip;
mod history;
mod i18n;
mod imageclip;
mod keygrab;
mod logfile;
mod recorder;
mod settings;
mod textclip;
mod tray;
mod wallpaper;

use std::{path::PathBuf, sync::Arc};

use peerdesk_net::PortInUse;
use peerdesk_proto::{InputEvent, Permissions};
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State, ipc::Channel, ipc::InvokeResponseBody};

use crate::{
    autoupdate::{AutoUpdate, WindowState},
    core::{ChatMessage, Core, LanDevice, NetError, NodeInfo, SessionInfo, ShareMonitor},
    settings::{Device, Settings},
};

type R<T> = Result<T, String>;

fn err(e: anyhow::Error) -> String {
    format!("{e:#}")
}

#[derive(Serialize)]
struct AppInfo {
    version: &'static str,
    protocol_version: u16,
    /// Fresh install: nothing to tell about "what's new".
    first_run: bool,
    /// The Windows computer name, offered as the device name.
    system_name: String,
    /// What the "auto" language is (see `i18n::system`), the same for every
    /// window and the tray.
    system_lang: &'static str,
    /// This version's items from the changelog of the language in use;
    /// the Turkish ones when that has none.
    notes: Vec<String>,
    /// This copy updates itself while the switch is on (see `autoupdate`);
    /// otherwise the start-up check asks.
    self_update: bool,
    /// This start came right after it updated itself.
    auto_updated: bool,
}

const CHANGELOG: &str = include_str!("../../../CHANGELOG.md");
const CHANGELOG_EN: &str = include_str!("../../../CHANGELOG.en.md");

/// The `- ` items under `## <version>` in the changelog.
fn release_notes(changelog: &str, version: &str) -> Vec<String> {
    changelog
        .lines()
        .skip_while(|l| l.trim() != format!("## {version}"))
        .skip(1)
        .take_while(|l| !l.starts_with("## "))
        .filter_map(|l| l.trim().strip_prefix("- ").map(str::to_string))
        .collect()
}

fn notes(version: &str) -> Vec<String> {
    let log = match i18n::current() {
        i18n::Lang::Tr => CHANGELOG,
        // The notes are only written in these two.
        _ => CHANGELOG_EN,
    };
    let notes = release_notes(log, version);
    if notes.is_empty() {
        release_notes(CHANGELOG, version)
    } else {
        notes
    }
}

#[tauri::command]
fn app_info(core: State<'_, Arc<Core>>, auto: State<'_, Arc<AutoUpdate>>) -> AppInfo {
    let version = env!("CARGO_PKG_VERSION");
    AppInfo {
        version,
        protocol_version: peerdesk_proto::PROTOCOL_VERSION,
        first_run: core.first_run,
        system_name: settings::system_name(),
        system_lang: i18n::system().code(),
        notes: notes(version),
        self_update: autoupdate::allowed(),
        auto_updated: auto.after_update().is_some(),
    }
}

/// The version downloaded in the background, waiting for a quiet moment.
#[tauri::command]
fn update_ready(auto: State<'_, Arc<AutoUpdate>>) -> Option<String> {
    auto.ready()
}

/// Install the waiting update now; PeerDesk starts again.
#[tauri::command]
fn install_update(
    app: AppHandle,
    core: State<'_, Arc<Core>>,
    auto: State<'_, Arc<AutoUpdate>>,
) -> R<()> {
    auto.install_now(&app, &core).map_err(err)
}

/// "Check for updates" on the About page, while this copy updates itself
/// (otherwise the page asks the updater itself, as at start-up).
#[tauri::command]
async fn check_update(app: AppHandle, auto: State<'_, Arc<AutoUpdate>>) -> R<autoupdate::Found> {
    auto.check_now(&app).await.map_err(err)
}

#[tauri::command]
fn get_settings(core: State<'_, Arc<Core>>) -> Settings {
    core.settings.lock().unwrap().clone()
}

/// Save settings; restarts the network when a network option changed. The
/// answer is true when that restart had to wait for the running session to end.
#[tauri::command]
async fn save_settings(app: AppHandle, core: State<'_, Arc<Core>>, settings: Settings) -> R<bool> {
    settings.validate().map_err(err)?;
    logfile::enable(settings.log_to_file);
    let (restart, language, auto_update, wallpaper, share_monitor, protect) = {
        let mut cur = core.settings.lock().unwrap();
        let restart = cur.relay_url != settings.relay_url
            || cur.private_mode != settings.private_mode
            || cur.port != settings.port
            || cur.upload_limit_mbps != settings.upload_limit_mbps;
        let language = (cur.language != settings.language).then(|| settings.language.clone());
        let auto_update = cur.auto_update != settings.auto_update;
        let wallpaper =
            (cur.hide_wallpaper != settings.hide_wallpaper).then_some(settings.hide_wallpaper);
        let share_monitor = cur.share_monitor != settings.share_monitor;
        let protect = cur.protect_view != settings.protect_view;
        let devices = std::mem::take(&mut cur.devices);
        let defaults_rev = cur.defaults_rev;
        let full_access = cur.full_access;
        let old = std::mem::replace(&mut *cur, settings);
        // The device list has its own commands; never overwrite it from here.
        cur.devices = devices;
        // Neither full access.
        cur.full_access = full_access;
        cur.defaults_rev = defaults_rev;
        if let Err(e) = cur.save() {
            // Not saved, so not in force either: the page shows the old
            // values again, and nothing below acts on new ones (a monitor
            // limit that looks switched on but is not, say).
            let devices = std::mem::take(&mut cur.devices);
            *cur = old;
            cur.devices = devices;
            return Err(err(e));
        }
        (
            restart,
            language,
            auto_update,
            wallpaper,
            share_monitor,
            protect,
        )
    };
    if auto_update {
        app.state::<Arc<AutoUpdate>>().wake();
    }
    if share_monitor && let Err(e) = core.apply_share_monitor().await {
        // Only the viewer could not be told (the connection just ended, say);
        // the choice itself is saved and in force.
        tracing::warn!("shared monitor: {e:#}");
    }
    // Turned on or off while this screen is shared: at once.
    if let Some(on) = wallpaper {
        core.set_hide_wallpaper(on);
    }
    if protect && let Ok(a) = core.active() {
        core.send_protection(&a).await;
    }
    core.sync_wake();
    // Outside the settings lock: the tray and windows work on the main thread.
    if let Some(l) = language {
        i18n::set(&l);
        tray::retranslate(&app);
        if let Some(bar) = app.get_webview_window(core::BAR_WINDOW) {
            let _ = bar.set_title(core::bar_title());
        }
        let _ = app.emit("language", i18n::current().code());
    }
    // Flagged before looking at the session, so that one ending right now
    // still sees it (start_node clears it again).
    if restart {
        core.defer_restart();
    }
    let mut deferred = false;
    if restart && core.active().is_err() {
        if let Err(e) = core.start_node().await {
            // Saved all the same: a taken port keeps the network offline, and
            // the port setting says why (`node_error`).
            if e.downcast_ref::<PortInUse>().is_none() {
                return Err(err(e));
            }
        }
    } else {
        deferred = restart;
        core.sync_restricted().await;
    }
    Ok(deferred)
}

/// Full access for the devices that have it (`Device::full_access`), from now on: "on", "limited" (on, but
/// this Windows account cannot open administrators' windows), "declined"
/// (the person said no to Windows' question), "connected" (not while someone
/// is connected) or "off".
#[tauri::command]
async fn set_full_access(core: State<'_, Arc<Core>>, on: bool) -> R<&'static str> {
    let core = core.inner().clone();
    let window = core.main_handle().unwrap_or(0);
    let mut answer = "off";
    if on {
        if core.is_host() {
            return Ok("connected");
        }
        let setup = tauri::async_runtime::spawn_blocking(move || admin::install(window))
            .await
            .map_err(|e| e.to_string())?
            .map_err(err)?;
        answer = match setup {
            admin::Setup::Ready => "on",
            admin::Setup::NotAdmin => "limited",
            admin::Setup::Declined => return Ok("declined"),
        };
    }
    {
        let mut s = core.settings.lock().unwrap();
        s.full_access = on;
        s.save().map_err(err)?;
    }
    if !on {
        core.check_full_access();
        // Windows asks before the helper goes. Not while someone is connected:
        // the question would blank the screen for a viewer who cannot answer
        // it. What stays behind is not used, and goes the next time.
        if !core.is_host() && admin::installed() {
            tauri::async_runtime::spawn_blocking(move || {
                if let Err(e) = admin::remove(window) {
                    tracing::warn!("removing the administrator helper: {e:#}");
                }
            });
        }
    }
    Ok(answer)
}

/// The monitors to choose from for `Settings::share_monitor`.
#[tauri::command]
async fn list_monitors() -> Vec<ShareMonitor> {
    core::share_monitors()
}

/// Rename, pin or unpin a device (adds it if unknown).
#[tauri::command]
async fn update_device(
    core: State<'_, Arc<Core>>,
    id: String,
    name: Option<String>,
    pinned: Option<bool>,
) -> R<Vec<Device>> {
    peerdesk_net::parse_node_id(id.trim()).map_err(err)?;
    let devices = {
        let mut s = core.settings.lock().unwrap();
        s.update_device(id.trim(), name, pinned);
        s.save().map_err(err)?;
        s.devices.clone()
    };
    core.sync_restricted().await;
    Ok(devices)
}

/// Give a device unattended access with at most `permissions`, or take it
/// away (`None`).
#[tauri::command]
fn set_unattended(
    core: State<'_, Arc<Core>>,
    id: String,
    permissions: Option<Permissions>,
) -> R<Vec<Device>> {
    let devices = {
        let mut s = core.settings.lock().unwrap();
        s.set_unattended(&id, permissions).map_err(err)?;
        s.save().map_err(err)?;
        s.devices.clone()
    };
    core.sync_wake();
    Ok(devices)
}

/// Give a device full access, or take it away, at once if it is connected.
#[tauri::command]
fn set_device_full_access(core: State<'_, Arc<Core>>, id: String, on: bool) -> R<Vec<Device>> {
    let devices = {
        let mut s = core.settings.lock().unwrap();
        s.set_device_full_access(&id, on).map_err(err)?;
        s.save().map_err(err)?;
        s.devices.clone()
    };
    core.check_full_access();
    Ok(devices)
}

#[tauri::command]
async fn remove_device(core: State<'_, Arc<Core>>, id: String) -> R<Vec<Device>> {
    let devices = {
        let mut s = core.settings.lock().unwrap();
        s.remove_device(&id);
        s.save().map_err(err)?;
        s.devices.clone()
    };
    core.check_full_access();
    // Removed from the list = a stranger again in restricted mode.
    core.sync_restricted().await;
    core.sync_wake();
    core.forget_wake(&id);
    Ok(devices)
}

/// IDs of the computers that allowed this one to switch them on (later
/// changes come as `wakeable` events).
#[tauri::command]
fn wakeable(core: State<'_, Arc<Core>>) -> Vec<String> {
    core.wakeable()
}

/// What on this computer will probably keep it from being woken: "none",
/// "wifi", "card" or "standby" (see `wake::Problem`).
#[tauri::command]
async fn wake_problem() -> Option<&'static str> {
    tauri::async_runtime::spawn_blocking(|| peerdesk_net::wake::problem().map(|p| p.as_str()))
        .await
        .ok()
        .flatten()
}

/// Send the wake-up signal. Nothing tells whether the computer heard it.
#[tauri::command]
async fn wake_device(core: State<'_, Arc<Core>>, id: String) -> R<()> {
    core.wake(&id).await.map_err(err)
}

/// Where a computer is reached from outside its network; may be empty.
#[tauri::command]
fn wake_address(core: State<'_, Arc<Core>>, id: String) -> String {
    core.wake_address(&id)
}

#[tauri::command]
fn set_wake_address(core: State<'_, Arc<Core>>, id: String, address: String) -> R<()> {
    core.set_wake_address(&id, &address).map_err(err)
}

/// New ID; the old one stops working for good.
#[tauri::command]
async fn regenerate_id(core: State<'_, Arc<Core>>) -> R<NodeInfo> {
    core.inner().regenerate_id().await.map_err(err)
}

#[tauri::command]
async fn node_info(core: State<'_, Arc<Core>>) -> R<Option<NodeInfo>> {
    Ok(core.node_info().await)
}

/// Why the network did not start, while it is offline because of that.
#[tauri::command]
fn node_error(core: State<'_, Arc<Core>>) -> Option<NetError> {
    core.net_error()
}

/// Incognito on (a new throwaway ID and name) or off (the usual ones back).
#[tauri::command]
async fn set_incognito(core: State<'_, Arc<Core>>, on: bool) -> R<NodeInfo> {
    core.inner().set_incognito(on).await.map_err(err)
}

#[derive(serde::Serialize)]
struct HistoryPage {
    /// Newest first.
    entries: Vec<history::Entry>,
    /// Older ones follow.
    more: bool,
}

/// Up to `limit` history entries older than `before` (an entry id), or the
/// newest ones.
#[tauri::command]
fn get_history(core: State<'_, Arc<Core>>, limit: usize, before: Option<u64>) -> HistoryPage {
    let h = core.history.lock().unwrap();
    let mut older = h
        .entries()
        .iter()
        .rev()
        .filter(|e| before.is_none_or(|b| e.id < b));
    let entries: Vec<_> = older.by_ref().take(limit).cloned().collect();
    HistoryPage {
        entries,
        more: older.next().is_some(),
    }
}

#[tauri::command]
fn clear_history(app: AppHandle, core: State<'_, Arc<Core>>) {
    core.history.lock().unwrap().clear();
    let _ = app.emit("history-changed", ());
}

/// Show the troubleshooting log's folder.
#[tauri::command]
fn open_logs() -> R<()> {
    let dir = logfile::dir();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    #[cfg(windows)]
    std::process::Command::new("explorer")
        .arg(&dir)
        .spawn()
        .map_err(|e| e.to_string())?;
    Ok(())
}

#[tauri::command]
async fn start_node(core: State<'_, Arc<Core>>) -> R<NodeInfo> {
    // A restart closes the node, and with it the open connection.
    if core.active().is_ok() {
        return Err("already connected".into());
    }
    core.start_node().await.map_err(err)
}

#[tauri::command]
async fn respond_incoming(
    core: State<'_, Arc<Core>>,
    request_id: u64,
    grant: Option<Permissions>,
) -> R<()> {
    core.inner().respond(request_id, grant).await.map_err(err)
}

#[tauri::command]
async fn connect(core: State<'_, Arc<Core>>, peer: String) -> R<SessionInfo> {
    core.inner().connect(peer.trim()).await.map_err(err)
}

/// Whether local discovery is on but cannot run, because no network is marked
/// as private in Windows (`lan-blocked` tells changes).
#[tauri::command]
fn lan_blocked(core: State<'_, Arc<Core>>) -> bool {
    core.lan_blocked()
}

/// Windows' own page about the network in use, where it is made private.
#[tauri::command]
fn open_network_settings() -> R<()> {
    #[cfg(windows)]
    std::process::Command::new("explorer")
        .arg("ms-settings:network-status")
        .spawn()
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// PeerDesk devices on the local network right now (`lan-devices` tells changes).
#[tauri::command]
fn lan_devices(core: State<'_, Arc<Core>>) -> Vec<LanDevice> {
    core.lan_devices()
}

/// Host: ask the viewer to swap sides.
#[tauri::command]
async fn request_reverse(core: State<'_, Arc<Core>>) -> R<()> {
    core.request_reverse().await.map_err(err)
}

/// Viewer: let the host watch this computer instead (`None` = no).
#[tauri::command]
async fn answer_reverse(core: State<'_, Arc<Core>>, grant: Option<Permissions>) -> R<()> {
    core.inner().answer_reverse(grant).await.map_err(err)
}

#[tauri::command]
fn cancel_connect(core: State<'_, Arc<Core>>) {
    core.cancel_connect();
}

#[tauri::command]
fn session_info(core: State<'_, Arc<Core>>) -> Option<SessionInfo> {
    core.session_info()
}

#[tauri::command]
fn show_main(core: State<'_, Arc<Core>>) {
    core.show_main();
}

/// Viewer: the other side's screen to the front.
#[tauri::command]
fn show_view(core: State<'_, Arc<Core>>, after_question: bool) {
    core.show_view(after_question);
}

/// Viewer: what the viewer window missed while it was loading.
#[tauri::command]
fn view_state(core: State<'_, Arc<Core>>) -> core::ViewState {
    core.view_state()
}

#[tauri::command]
async fn send_pointer(core: State<'_, Arc<Core>>, x: f32, y: f32, visible: bool) -> R<()> {
    core.send_pointer(x, y, visible).await.map_err(err)
}

#[tauri::command]
async fn disconnect(core: State<'_, Arc<Core>>) -> R<()> {
    core.disconnect().await.map_err(err)
}

#[tauri::command]
async fn start_view(
    core: State<'_, Arc<Core>>,
    monitor: u32,
    channel: Channel<InvokeResponseBody>,
) -> R<()> {
    core.start_view(monitor, channel).await.map_err(err)
}

#[tauri::command]
async fn set_permissions(core: State<'_, Arc<Core>>, permissions: Permissions) -> R<Permissions> {
    core.set_permissions(permissions).await.map_err(err)
}

#[tauri::command]
async fn request_keyframe(core: State<'_, Arc<Core>>) -> R<()> {
    core.request_keyframe().await.map_err(err)
}

#[tauri::command]
async fn send_input(core: State<'_, Arc<Core>>, events: Vec<InputEvent>) -> R<()> {
    core.send_input(events).await.map_err(err)
}

#[tauri::command]
async fn send_key(core: State<'_, Arc<Core>>, code: String, down: bool) -> R<()> {
    let Some(ev) = core::key_event(&code, down) else {
        return Ok(());
    };
    core.send_input(vec![ev]).await.map_err(err)
}

/// Viewer: take the Windows key and other system shortcuts for the other side.
#[tauri::command]
fn set_key_grab(core: State<'_, Arc<Core>>, on: bool) -> R<()> {
    core.inner().set_key_grab(on).map_err(err)
}

#[tauri::command]
async fn send_chat(core: State<'_, Arc<Core>>, text: String) -> R<()> {
    core.send_chat(&text).await.map_err(err)
}

/// This session's chat so far: a window that opens later catches up.
#[tauri::command]
fn chat_log(core: State<'_, Arc<Core>>) -> Vec<ChatMessage> {
    core.chat_log()
}

/// Host: returns once the mouse button now held on the bar is up.
#[tauri::command]
async fn bar_mouse_up(core: State<'_, Arc<Core>>) -> R<()> {
    core.bar_mouse_up().await;
    Ok(())
}

/// Host: the keyboard goes back to the window before the bar.
#[tauri::command]
fn bar_give_focus_back(core: State<'_, Arc<Core>>) {
    core.bar_give_focus_back();
}

/// Host: show or hide the chat under the bar.
#[tauri::command]
fn bar_chat(core: State<'_, Arc<Core>>, open: bool) -> R<()> {
    core.set_bar_chat(open).map_err(err)
}

#[tauri::command]
async fn send_files(core: State<'_, Arc<Core>>, paths: Vec<PathBuf>) -> R<u64> {
    core.send_files(paths).await.map_err(err)
}

#[tauri::command]
async fn answer_files(core: State<'_, Arc<Core>>, id: u64, accept: bool) -> R<()> {
    core.inner().answer_files(id, accept).await.map_err(err)
}

#[tauri::command]
fn get_autostart() -> bool {
    autostart::enabled()
}

#[tauri::command]
fn set_autostart(on: bool) -> R<bool> {
    autostart::set(on).map_err(err)?;
    Ok(autostart::enabled())
}

/// Stop a running file transfer: `dir` "out" (sending) or "in" (receiving).
#[tauri::command]
async fn cancel_file(core: State<'_, Arc<Core>>, id: u64, dir: String) -> R<()> {
    core.cancel_file(id, &dir).await.map_err(err)
}

/// Show the downloads folder in Explorer.
#[tauri::command]
fn open_downloads(core: State<'_, Arc<Core>>) -> R<()> {
    let dir = core.settings.lock().unwrap().downloads();
    open_folder(&dir)
}

/// Show the folder with screenshots and recordings in Explorer.
#[tauri::command]
fn open_recordings(core: State<'_, Arc<Core>>) -> R<()> {
    let dir = core.settings.lock().unwrap().recordings();
    open_folder(&dir)
}

fn open_folder(dir: &std::path::Path) -> R<()> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    #[cfg(windows)]
    std::process::Command::new("explorer")
        .arg(dir)
        .spawn()
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// Viewer: ask the other side for one screenshot (`screenshot` tells the answer).
#[tauri::command]
async fn ask_screenshot(core: State<'_, Arc<Core>>) -> R<()> {
    core.ask_screenshot().await.map_err(err)
}

/// Viewer: take that request back.
#[tauri::command]
async fn drop_screenshot(core: State<'_, Arc<Core>>) -> R<()> {
    core.drop_screenshot().await.map_err(err)
}

/// Host: the answer to the viewer's request `id` for a screenshot.
#[tauri::command]
async fn answer_screenshot(core: State<'_, Arc<Core>>, id: u32, allow: bool) -> R<()> {
    core.answer_screenshot(id, allow).await.map_err(err)
}

/// Viewer: keep a picture of the remote screen (the PNG is the request's
/// body), once the other side said yes.
#[tauri::command]
async fn save_screenshot(core: State<'_, Arc<Core>>, request: tauri::ipc::Request<'_>) -> R<()> {
    let tauri::ipc::InvokeBody::Raw(png) = request.body() else {
        return Err("no picture".into());
    };
    core.use_screenshot().map_err(err)?;
    let dir = core.settings.lock().unwrap().recordings();
    recorder::save_screenshot(&dir, png).map_err(err)?;
    Ok(())
}

/// Viewer: ask the other side whether we may record, and start on its yes.
#[tauri::command]
async fn start_recording(core: State<'_, Arc<Core>>) -> R<()> {
    core.start_recording().await.map_err(err)
}

/// Viewer: end the recording, or take the request back.
#[tauri::command]
async fn stop_recording(core: State<'_, Arc<Core>>) -> R<()> {
    core.stop_recording().await.map_err(err)
}

/// Host: the answer to the viewer's request `id` to record.
#[tauri::command]
async fn answer_recording(core: State<'_, Arc<Core>>, id: u32, allow: bool) -> R<()> {
    core.answer_recording(id, allow).await.map_err(err)
}

/// Host: the viewer may not record any longer.
#[tauri::command]
async fn stop_peer_recording(core: State<'_, Arc<Core>>) -> R<()> {
    core.stop_peer_recording().await.map_err(err)
}

/// Host: is the viewer recording?
#[tauri::command]
fn peer_recording(core: State<'_, Arc<Core>>) -> bool {
    core.peer_recording()
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // A helper copy that only holds the viewer's keyboard hook (keygrab.rs).
    #[cfg(windows)]
    {
        let mut args = std::env::args().skip(1);
        match args.next().as_deref() {
            Some(keygrab::FLAG) => {
                keygrab::helper_main(args.next().and_then(|w| w.parse().ok()).unwrap_or(0));
                return;
            }
            // Full access: as administrator (admin.rs).
            Some(admin::SETUP) => std::process::exit(admin::setup_main()),
            Some(admin::REMOVE) => std::process::exit(admin::remove_main()),
            Some(admin::HELPER) => std::process::exit(admin::helper_main()),
            _ => {}
        }
    }
    {
        use tracing_subscriber::{
            Layer as _, layer::SubscriberExt as _, util::SubscriberInitExt as _,
        };
        let console = tracing_subscriber::EnvFilter::try_from_default_env()
            .unwrap_or_else(|_| "warn,peerdesk=info".into());
        // The troubleshooting log: PeerDesk's own messages only (see logfile.rs).
        let file = tracing_subscriber::filter::Targets::new()
            .with_target("peerdesk", tracing::Level::INFO);
        let _ = tracing_subscriber::registry()
            .with(tracing_subscriber::fmt::layer().with_filter(console))
            .with(
                tracing_subscriber::fmt::layer()
                    .with_ansi(false)
                    .with_writer(|| logfile::Line)
                    .with_filter(file),
            )
            .try_init();
    }
    #[cfg(windows)]
    peerdesk_input::enable_dpi_awareness();

    // Windows hands a low-level hook nothing while a window of its own process
    // is in front and that process reads raw input, which the window library
    // does by default. With the bar or the main window in front, the person
    // here could then not take the mouse back (see LocalInputWatch).
    let mut builder =
        tauri::Builder::default().device_event_filter(tauri::DeviceEventFilter::Always);
    // One PeerDesk per user: starting it again (e.g. while it waits in the
    // tray) brings the running one forward instead of a second copy with the
    // same ID. PEERDESK_INSTANCE allows extra copies, for testing
    // two devices on one computer. It does not separate their files: set
    // APPDATA, LOCALAPPDATA and WEBVIEW2_USER_DATA_FOLDER too, or the copy
    // uses (and overwrites) the real settings and ID.
    if std::env::var_os("PEERDESK_INSTANCE").is_none() {
        builder = builder.plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            app.state::<Arc<Core>>().show_main();
        }));
    }
    builder
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_process::init())
        .setup(|app| {
            let core = Core::new(app.handle().clone());
            logfile::enable(core.settings.lock().unwrap().log_to_file);
            app.manage(core.clone());
            #[cfg(windows)]
            {
                let core = core.clone();
                awake::on_resume(move |how| core.resumed(how));
            }
            // A run that ended while hiding the wallpaper leaves it hidden.
            wallpaper::restore_leftover();
            i18n::set(&core.settings.lock().unwrap().language);
            if let Err(e) = tray::create(app.handle()) {
                tracing::warn!("tray icon: {e}");
            }
            autostart::refresh();
            // The window is created hidden (tauri.conf.json). Right after an
            // update it goes back the way it was; at login it waits in the
            // tray if it may, otherwise on the taskbar.
            let auto = AutoUpdate::start(app.handle());
            let start = auto.after_update().unwrap_or_else(|| {
                if !autostart::launched_at_login() {
                    WindowState::Shown
                } else if core.settings.lock().unwrap().close_to_tray {
                    WindowState::Hidden
                } else {
                    WindowState::Minimized
                }
            });
            if let Some(w) = app.get_webview_window("main") {
                start.apply(&w);
            }
            app.manage(auto);
            tauri::async_runtime::spawn(async move {
                if let Err(e) = core.start_node().await {
                    tracing::error!("network start failed: {e:#}");
                }
            });
            Ok(())
        })
        .on_window_event(|window, event| {
            let tauri::WindowEvent::CloseRequested { api, .. } = event else {
                return;
            };
            let core = window.state::<Arc<Core>>().inner().clone();
            // Closing the other side's screen ends the connection, and that
            // closes the window.
            if window.label() == core::VIEW_WINDOW {
                api.prevent_close();
                tauri::async_runtime::spawn(async move {
                    let _ = core.disconnect().await;
                });
                return;
            }
            if window.label() != "main" {
                return;
            }
            if !core.settings.lock().unwrap().close_to_tray {
                // Quitting: end the session cleanly first.
                api.prevent_close();
                tray::quit(window.app_handle());
                return;
            }
            api.prevent_close();
            // A request still waiting for an answer goes too: approved later,
            // it would open a session in a window nobody sees.
            core.cancel_connect();
            // The other side's screen has a window of its own, and stays.
            let _ = window.hide();
        })
        .invoke_handler(tauri::generate_handler![
            app_info,
            get_settings,
            save_settings,
            set_full_access,
            list_monitors,
            update_device,
            remove_device,
            set_unattended,
            set_device_full_access,
            node_info,
            node_error,
            start_node,
            regenerate_id,
            set_incognito,
            get_history,
            clear_history,
            open_logs,
            respond_incoming,
            connect,
            cancel_connect,
            lan_devices,
            lan_blocked,
            open_network_settings,
            wakeable,
            wake_problem,
            wake_device,
            wake_address,
            set_wake_address,
            request_reverse,
            answer_reverse,
            session_info,
            show_main,
            send_pointer,
            disconnect,
            start_view,
            request_keyframe,
            set_permissions,
            send_input,
            send_key,
            set_key_grab,
            show_view,
            view_state,
            send_chat,
            chat_log,
            bar_chat,
            bar_mouse_up,
            bar_give_focus_back,
            send_files,
            answer_files,
            cancel_file,
            open_downloads,
            open_recordings,
            ask_screenshot,
            drop_screenshot,
            answer_screenshot,
            save_screenshot,
            start_recording,
            stop_recording,
            answer_recording,
            stop_peer_recording,
            peer_recording,
            get_autostart,
            set_autostart,
            update_ready,
            install_update,
            check_update,
        ])
        .run(tauri::generate_context!())
        .expect("error while running PeerDesk");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notes_of_this_version_only() {
        let log = "# X\n\n## 0.4.0\n\n- Yeni\n- İkinci\n\n## 0.3.0\n\n- Eski\n";
        assert_eq!(release_notes(log, "0.4.0"), ["Yeni", "İkinci"]);
        assert_eq!(release_notes(log, "0.3.0"), ["Eski"]);
        assert!(release_notes(log, "9.9.9").is_empty());
    }

    /// The app shows one or the other, so both list the same versions
    /// with the same number of items.
    #[test]
    fn changelogs_in_step() {
        let versions = |log: &str| -> Vec<(String, usize)> {
            log.lines()
                .filter_map(|l| l.strip_prefix("## "))
                .map(|v| (v.to_string(), release_notes(log, v).len()))
                .collect()
        };
        assert_eq!(versions(CHANGELOG), versions(CHANGELOG_EN));
    }
}
