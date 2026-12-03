mod core;
mod settings;

use std::{path::PathBuf, sync::Arc};

use peerdesk_proto::{InputEvent, Permissions};
use serde::Serialize;
use tauri::{Manager, State, ipc::Channel, ipc::InvokeResponseBody};

use crate::{
    core::{Core, NodeInfo, SessionInfo},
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
}

#[tauri::command]
fn app_info() -> AppInfo {
    AppInfo {
        version: env!("CARGO_PKG_VERSION"),
        protocol_version: peerdesk_proto::PROTOCOL_VERSION,
    }
}

#[tauri::command]
fn get_settings(core: State<'_, Arc<Core>>) -> Settings {
    core.settings.lock().unwrap().clone()
}

/// Save settings; restarts the network when a network option changed.
#[tauri::command]
async fn save_settings(core: State<'_, Arc<Core>>, settings: Settings) -> R<()> {
    let restart = {
        let mut cur = core.settings.lock().unwrap();
        let restart = cur.relay_url != settings.relay_url
            || cur.private_mode != settings.private_mode
            || cur.require_password != settings.require_password
            || cur.upload_limit_mbps != settings.upload_limit_mbps;
        let devices = std::mem::take(&mut cur.devices);
        *cur = settings;
        // The device list has its own commands; never overwrite it from here.
        cur.devices = devices;
        cur.save().map_err(err)?;
        restart
    };
    if restart && core.active().is_err() {
        core.start_node().await.map_err(err)?;
    }
    Ok(())
}

/// Rename, pin or unpin a device (adds it if unknown).
#[tauri::command]
fn update_device(
    core: State<'_, Arc<Core>>,
    id: String,
    name: Option<String>,
    pinned: Option<bool>,
) -> R<Vec<Device>> {
    let mut s = core.settings.lock().unwrap();
    peerdesk_net::parse_node_id(id.trim()).map_err(err)?;
    s.update_device(id.trim(), name, pinned);
    s.save().map_err(err)?;
    Ok(s.devices.clone())
}

#[tauri::command]
fn remove_device(core: State<'_, Arc<Core>>, id: String) -> R<Vec<Device>> {
    let mut s = core.settings.lock().unwrap();
    s.remove_device(&id);
    s.save().map_err(err)?;
    Ok(s.devices.clone())
}

#[tauri::command]
async fn node_info(core: State<'_, Arc<Core>>) -> R<Option<NodeInfo>> {
    Ok(core.node_info().await)
}

#[tauri::command]
async fn start_node(core: State<'_, Arc<Core>>) -> R<NodeInfo> {
    core.start_node().await.map_err(err)
}

/// Set (or with `None` remove) the permanent password.
#[tauri::command]
async fn set_password(core: State<'_, Arc<Core>>, password: Option<String>) -> R<()> {
    let dir = peerdesk_net::identity::default_config_dir();
    match password {
        Some(p) => peerdesk_net::security::set_permanent_password(&dir, &p).map_err(err)?,
        None => {
            peerdesk_net::security::clear_permanent_password(&dir).map_err(err)?;
        }
    }
    if core.active().is_err() {
        core.start_node().await.map_err(err)?;
    }
    Ok(())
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
async fn connect(
    core: State<'_, Arc<Core>>,
    peer: String,
    password: Option<String>,
) -> R<SessionInfo> {
    core.inner()
        .connect(peer.trim(), password.filter(|p| !p.is_empty()))
        .await
        .map_err(err)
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

#[tauri::command]
async fn send_files(core: State<'_, Arc<Core>>, paths: Vec<PathBuf>) -> R<u64> {
    core.send_files(paths).await.map_err(err)
}

#[tauri::command]
async fn answer_files(core: State<'_, Arc<Core>>, id: u64, accept: bool) -> R<()> {
    core.inner().answer_files(id, accept).await.map_err(err)
}

/// Show the downloads folder in Explorer.
#[tauri::command]
fn open_downloads(core: State<'_, Arc<Core>>) -> R<()> {
    let dir = core.settings.lock().unwrap().downloads();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    #[cfg(windows)]
    std::process::Command::new("explorer")
        .arg(&dir)
        .spawn()
        .map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "warn,peerdesk=info".into()),
        )
        .try_init();
    #[cfg(windows)]
    peerdesk_input::enable_dpi_awareness();

    tauri::Builder::default()
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_process::init())
        .setup(|app| {
            let core = Core::new(app.handle().clone());
            app.manage(core.clone());
            tauri::async_runtime::spawn(async move {
                if let Err(e) = core.start_node().await {
                    tracing::error!("network start failed: {e:#}");
                }
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            app_info,
            get_settings,
            save_settings,
            update_device,
            remove_device,
            node_info,
            start_node,
            set_password,
            respond_incoming,
            connect,
            cancel_connect,
            session_info,
            show_main,
            send_pointer,
            disconnect,
            start_view,
            request_keyframe,
            set_permissions,
            send_input,
            send_key,
            send_files,
            answer_files,
            open_downloads,
        ])
        .run(tauri::generate_context!())
        .expect("error while running PeerDesk");
}
