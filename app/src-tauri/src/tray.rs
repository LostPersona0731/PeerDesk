//! Notification area icon: PeerDesk keeps running there when its window is
//! closed, so requests still arrive. Left click opens the window; the menu
//! opens it, copies the ID or quits for real.

use std::sync::{Arc, Mutex};

use tauri::{
    AppHandle, Manager as _, Wry,
    menu::{Menu, MenuItem, PredefinedMenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
};

use crate::{
    autoupdate::AutoUpdate,
    core::Core,
    i18n::{Text, t},
};

const ID: &str = "main";

/// Who is connected, for the tooltip; kept to redo it in another language.
static PEER: Mutex<Option<String>> = Mutex::new(None);

/// The menu's items with their texts, to change the language later.
static ITEMS: Mutex<Vec<(MenuItem<Wry>, Text)>> = Mutex::new(Vec::new());

fn menu(app: &AppHandle) -> tauri::Result<Menu<Wry>> {
    let item = |id: &str, text: Text| -> tauri::Result<MenuItem<Wry>> {
        let i = MenuItem::with_id(app, id, t(text), true, None::<&str>)?;
        ITEMS.lock().unwrap().push((i.clone(), text));
        Ok(i)
    };
    let open = item("open", Text::Open)?;
    let copy = item("copy-id", Text::CopyId)?;
    let exit = item("quit", Text::Quit)?;
    let sep = PredefinedMenuItem::separator(app)?;
    Menu::with_items(app, &[&open, &copy, &sep, &exit])
}

fn tooltip() -> String {
    let peer = PEER.lock().unwrap().clone();
    match peer {
        Some(p) => t(Text::ConnectedTo).replace("{peer}", &p),
        None => "PeerDesk".to_string(),
    }
}

pub fn create(app: &AppHandle) -> tauri::Result<()> {
    let mut tray = TrayIconBuilder::with_id(ID)
        .tooltip(tooltip())
        .menu(&menu(app)?)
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
    *PEER.lock().unwrap() = peer.map(str::to_string);
    if let Some(t) = app.tray_by_id(ID) {
        let _ = t.set_tooltip(Some(tooltip()));
    }
}

/// Menu and tooltip again, in the language now chosen.
pub fn retranslate(app: &AppHandle) {
    // Cloned out: the menu works on the main thread, never under our lock.
    let items = ITEMS.lock().unwrap().clone();
    for (item, text) in items {
        let _ = item.set_text(t(text));
    }
    if let Some(tray) = app.tray_by_id(ID) {
        let _ = tray.set_tooltip(Some(tooltip()));
    }
}

/// Quit for real: end the session cleanly first, then exit.
pub fn quit(app: &AppHandle) {
    let (app, core) = (app.clone(), core(&app.clone()));
    tauri::async_runtime::spawn(async move {
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), core.disconnect()).await;
        // A hidden desktop picture goes back first (wallpaper.rs); past
        // this, the next start puts it back.
        let _ = tokio::time::timeout(
            std::time::Duration::from_secs(3),
            crate::wallpaper::settle(),
        )
        .await;
        // A recording can only be played once its file is closed.
        let _ = tokio::time::timeout(std::time::Duration::from_secs(5), crate::recorder::settle())
            .await;
        // A downloaded update goes in on the way out (Windows: ends here).
        app.state::<Arc<AutoUpdate>>().install_on_quit(&app, &core);
        app.exit(0);
    });
}

fn core(app: &AppHandle) -> Arc<Core> {
    app.state::<Arc<Core>>().inner().clone()
}
