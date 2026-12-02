use serde::Serialize;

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

/// This machine's PeerDesk ID (created on first run).
#[tauri::command]
fn my_id() -> Result<String, String> {
    let path = peerdesk_net::identity::default_key_path();
    peerdesk_net::identity::load_or_create(&path)
        .map(|key| key.public().to_string())
        .map_err(|e| format!("{e:#}"))
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![app_info, my_id])
        .run(tauri::generate_context!())
        .expect("error while running PeerDesk");
}
