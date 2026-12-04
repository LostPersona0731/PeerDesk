//! Notification area icon: PeerDesk keeps running there when its window is
//! closed, so requests still arrive. Left click opens the window; the menu
//! opens it, copies the ID or quits for real.

use std::sync::Arc;

use tauri::{
    AppHandle, Manager as _,
    menu::{Menu, MenuItem, PredefinedMenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
};

use crate::core::Core;

const ID: &str = "main";

pub fn create(app: &AppHandle) -> tauri::Result<()> {
    let open = MenuItem::with_id(app, "open", "PeerDesk'i aç", true, None::<&str>)?;
    let copy = MenuItem::with_id(app, "copy-id", "ID'mi kopyala", true, None::<&str>)?;
    let exit = MenuItem::with_id(app, "quit", "Çık", true, None::<&str>)?;
    let sep = PredefinedMenuItem::separator(app)?;
    let menu = Menu::with_items(app, &[&open, &copy, &sep, &exit])?;
    let mut tray = TrayIconBuilder::with_id(ID)
        .tooltip("PeerDesk")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, e| match e.id().as_ref() {
            "open" => core(app).show_main(),
            "copy-id" => {
                let core = core(app);
                tauri::async_runtime::spawn(async move {
                    if let Some(info) = core.node_info().await
                        && let Ok(mut cb) = arboard::Clipboard::new()
                    {
                        let _ = cb.set_text(info.id);
                    }
                });
            }
            "quit" => quit(app),
            _ => {}
        })
        .on_tray_icon_event(|tray, e| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = e
            {
                core(tray.app_handle()).show_main();
            }
        });
    if let Some(icon) = app.default_window_icon() {
        tray = tray.icon(icon.clone());
    }
    tray.build(app)?;
    Ok(())
}

/// Tooltip that says whether someone is connected.
pub fn set_connected(app: &AppHandle, peer: Option<&str>) {
    if let Some(t) = app.tray_by_id(ID) {
        let text = match peer {
            Some(p) => format!("PeerDesk: {p} ile bağlı"),
            None => "PeerDesk".to_string(),
        };
        let _ = t.set_tooltip(Some(text));
    }
}

/// Quit for real: end the session cleanly first, then exit.
pub fn quit(app: &AppHandle) {
    let (app, core) = (app.clone(), core(&app.clone()));
    tauri::async_runtime::spawn(async move {
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), core.disconnect()).await;
        app.exit(0);
    });
}

fn core(app: &AppHandle) -> Arc<Core> {
    app.state::<Arc<Core>>().inner().clone()
}
