//! Session controller: owns the node, the active session and everything that
//! runs while connected. Talks to the UI through events and commands.

use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use anyhow::{Context, Result, anyhow, bail};
use peerdesk_net::{
    IncomingSession, Node, NodeId, NodeOptions, PathKind, Rejected, RelayChoice, Session, identity,
};
use peerdesk_proto::{
    ControlMessage, EncoderPreference, FileEntry, FileOffer, InputEvent, Permissions, RejectReason,
    ScreenRequest,
};
use peerdesk_stream::{audio::AudioReceiver, host::ScreenHost, viewer::VideoReceiver};
use peerdesk_transfer::Hash;
use serde::Serialize;
use tauri::{
    AppHandle, Emitter, Manager as _, WebviewUrl, WebviewWindow, WebviewWindowBuilder,
    ipc::Channel, ipc::InvokeResponseBody,
};
use tokio::sync::RwLock;

use crate::settings::Settings;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    /// We watch / control the peer.
    Viewer,
    /// The peer watches / controls us.
    Host,
}

/// What the UI needs to know about the node.
#[derive(Debug, Clone, Serialize)]
pub struct NodeInfo {
    pub id: String,
    pub online: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct SessionInfo {
    pub role: Role,
    pub peer: String,
    /// The name the peer introduced itself with, if any.
    pub peer_name: Option<String>,
    pub granted: Permissions,
    /// What the viewer asked for: the most the host can switch on.
    pub requested: Permissions,
}

#[derive(Debug, Clone, Serialize)]
struct IncomingEvent {
    request_id: u64,
    peer: String,
    /// The requester's device name, if it told us.
    name: Option<String>,
    app_version: String,
    requested: Permissions,
}

pub struct Core {
    app: AppHandle,
    pub settings: Mutex<Settings>,
    /// No settings existed at start-up: a fresh install.
    pub first_run: bool,
    node: RwLock<Option<Arc<Node>>>,
    pending: Mutex<HashMap<u64, IncomingSession>>,
    active: Mutex<Option<Arc<Active>>>,
    next_id: AtomicU64,
    /// Fires to give up the connection request in progress.
    cancel_connect: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
    /// Where the host bar was before it was tucked away to the bottom edge.
    bar_pos: Mutex<Option<tauri::PhysicalPosition<i32>>>,
}

/// Host bar size, open and tucked away (logical pixels).
const BAR_SIZE: (f64, f64) = (380.0, 52.0);
const BAR_TAB_SIZE: (f64, f64) = (84.0, 26.0);

/// Window labels: the small bar shown while someone is connected to us, and
/// the viewer's pointer drawn on our screen.
pub const BAR_WINDOW: &str = "hostbar";
const POINTER_WINDOW: &str = "pointer";

/// The one connected session.
pub struct Active {
    pub session: Arc<Session>,
    pub role: Role,
    node: Arc<Node>,
    downloads: PathBuf,
    // Host side.
    screen: Mutex<Option<ScreenHost>>,
    monitor: std::sync::atomic::AtomicU32,
    #[cfg(windows)]
    input: Mutex<Option<peerdesk_input::Injector>>,
    /// Notices the person at this computer using the mouse.
    #[cfg(windows)]
    local_mouse: Mutex<Option<peerdesk_input::LocalMouseWatch>>,
    // Viewer side.
    view_tasks: Mutex<Vec<tauri::async_runtime::JoinHandle<()>>>,
    // Files, both directions.
    outgoing: Mutex<HashMap<u64, Hash>>,
    incoming: Mutex<HashMap<u64, FileOffer>>,
    next_offer: AtomicU64,
    clipboard: Mutex<ClipboardState>,
    /// What the viewer asked for; the host never grants more.
    requested: Permissions,
}

#[derive(Default)]
struct ClipboardState {
    /// Last text we saw locally or set from the peer: not sent again.
    last: String,
}

impl Core {
    pub fn new(app: AppHandle) -> Arc<Self> {
        let (settings, first_run) = Settings::load();
        // Passwords are gone (restricted mode replaced them): drop the hash
        // an older version may have left behind.
        let _ = std::fs::remove_file(identity::default_config_dir().join("password"));
        Arc::new(Self {
            app,
            settings: Mutex::new(settings),
            first_run,
            node: RwLock::new(None),
            pending: Mutex::new(HashMap::new()),
            active: Mutex::new(None),
            next_id: AtomicU64::new(1),
            cancel_connect: Mutex::new(None),
            bar_pos: Mutex::new(None),
        })
    }

    fn emit<S: Serialize + Clone>(&self, event: &str, payload: S) {
        if let Err(e) = self.app.emit(event, payload) {
            tracing::warn!("emit {event}: {e}");
        }
    }

    /// (Re)start the node with the current settings.
    pub async fn start_node(self: &Arc<Self>) -> Result<NodeInfo> {
        if let Some(old) = self.node.write().await.take() {
            old.close().await;
        }
        let s = self.settings.lock().unwrap().clone();
        let relay = if s.relay_url.trim().is_empty() {
            RelayChoice::Default
        } else {
            RelayChoice::Custom(vec![
                s.relay_url.trim().parse().context("invalid relay URL")?,
            ])
        };
        let opts = NodeOptions {
            relay,
            upload_limit: (s.upload_limit_mbps > 0)
                .then(|| u64::from(s.upload_limit_mbps) * 1_000_000 / 8),
            private: s.private_mode,
        };
        let key = identity::load_or_create(&identity::default_key_path())?;
        let node = Arc::new(Node::bind(key, &identity::default_data_dir(), opts).await?);
        self.apply_restricted(&node);
        *self.node.write().await = Some(node.clone());

        let me = self.clone();
        let accept_node = node.clone();
        tauri::async_runtime::spawn(async move {
            while let Some(incoming) = accept_node.accept().await {
                me.on_incoming(incoming);
            }
        });

        let online = node.wait_online(Duration::from_secs(8)).await;
        let info = self.node_info_of(&node, online);
        self.emit("node", info.clone());
        Ok(info)
    }

    fn node_info_of(&self, node: &Node, online: bool) -> NodeInfo {
        NodeInfo {
            id: node.id().to_string(),
            online,
        }
    }

    /// Restricted mode: only devices in our list may send requests.
    fn apply_restricted(&self, node: &Node) {
        let allowed = {
            let s = self.settings.lock().unwrap();
            s.restricted.then(|| {
                s.devices
                    .iter()
                    .filter_map(|d| peerdesk_net::parse_node_id(&d.id).ok())
                    .collect()
            })
        };
        node.security().set_allowed(allowed);
    }

    /// Settings or the device list changed: update the doorbell's allow-list.
    pub async fn sync_restricted(&self) {
        if let Some(node) = self.node.read().await.clone() {
            self.apply_restricted(&node);
        }
    }

    /// Throw the ID away and start with a new one. Whoever knew the old ID
    /// can no longer reach this device at all.
    pub async fn regenerate_id(self: &Arc<Self>) -> Result<NodeInfo> {
        if self.active.lock().unwrap().is_some() {
            bail!("already connected");
        }
        // Nobody may be waiting on the old ID.
        for (_, mut incoming) in self.pending.lock().unwrap().drain() {
            tauri::async_runtime::spawn(async move {
                incoming.reject(RejectReason::UserDeclined).await;
            });
        }
        if let Some(old) = self.node.write().await.take() {
            old.close().await;
        }
        identity::regenerate(&identity::default_key_path())?;
        self.start_node().await
    }

    pub async fn node_info(&self) -> Option<NodeInfo> {
        let node = self.node.read().await.clone()?;
        let online = node.home_relay().is_some();
        Some(self.node_info_of(&node, online))
    }

    async fn node(&self) -> Result<Arc<Node>> {
        self.node
            .read()
            .await
            .clone()
            .ok_or_else(|| anyhow!("network is still starting"))
    }

    fn on_incoming(self: &Arc<Self>, mut incoming: IncomingSession) {
        if self.active.lock().unwrap().is_some() {
            // One session at a time.
            tauri::async_runtime::spawn(async move {
                incoming.reject(RejectReason::UserDeclined).await;
            });
            return;
        }
        let request_id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let event = IncomingEvent {
            request_id,
            peer: incoming.peer().to_string(),
            name: incoming.name.clone(),
            app_version: incoming.app_version.clone(),
            requested: incoming.requested,
        };
        let gone = incoming.closed();
        self.pending.lock().unwrap().insert(request_id, incoming);
        // Started minimized with Windows or just tucked away: bring the
        // question to the front so the request is not missed.
        self.show_main();
        self.emit("incoming", event);
        // The requester may give up before we answer: close the question.
        let me = self.clone();
        tauri::async_runtime::spawn(async move {
            gone.await;
            if me.pending.lock().unwrap().remove(&request_id).is_some() {
                me.emit("incoming-cancelled", request_id);
            }
        });
    }

    /// The user answered the approval dialog.
    pub async fn respond(
        self: &Arc<Self>,
        request_id: u64,
        grant: Option<Permissions>,
    ) -> Result<()> {
        let mut incoming = self
            .pending
            .lock()
            .unwrap()
            .remove(&request_id)
            .context("request expired")?;
        let Some(grant) = grant else {
            incoming.reject(RejectReason::UserDeclined).await;
            return Ok(());
        };
        let requested = incoming.requested;
        let granted = peerdesk_net::intersect(grant, requested);
        let name = self.settings.lock().unwrap().my_name();
        let session = incoming.accept(granted, name).await?;
        self.start_session(session, Role::Host, requested).await;
        Ok(())
    }

    /// Ask a peer for a session. Short error codes ("declined", "not_allowed"
    /// ...) are turned into sentences by the UI.
    pub async fn connect(self: &Arc<Self>, peer: &str) -> Result<SessionInfo> {
        if self.active.lock().unwrap().is_some() {
            bail!("already connected");
        }
        let peer: NodeId = peerdesk_net::parse_node_id(peer)?;
        let node = self.node().await?;
        let name = self.settings.lock().unwrap().my_name();
        let (cancel, cancelled) = tokio::sync::oneshot::channel();
        *self.cancel_connect.lock().unwrap() = Some(cancel);
        // Dropping the attempt closes the request on the other side too.
        let attempt = tokio::select! {
            r = node.connect(peer, name) => Some(r),
            _ = cancelled => None,
        };
        self.cancel_connect.lock().unwrap().take();
        let Some(attempt) = attempt else {
            bail!("cancelled");
        };
        let session = match attempt {
            Ok(s) => s,
            Err(e) => {
                return Err(match e.downcast_ref::<Rejected>() {
                    Some(Rejected(RejectReason::NotAllowed)) => anyhow!("not_allowed"),
                    Some(Rejected(RejectReason::UserDeclined)) => anyhow!("declined"),
                    Some(Rejected(RejectReason::RateLimited)) => anyhow!("rate_limited"),
                    Some(Rejected(RejectReason::IncompatibleVersion)) => anyhow!("incompatible"),
                    _ => e,
                });
            }
        };
        Ok(self
            .start_session(session, Role::Viewer, Permissions::FULL)
            .await)
    }

    /// Give up the connection request that is waiting for an answer.
    pub fn cancel_connect(&self) {
        if let Some(cancel) = self.cancel_connect.lock().unwrap().take() {
            let _ = cancel.send(());
        }
    }

    async fn start_session(
        self: &Arc<Self>,
        session: Session,
        role: Role,
        requested: Permissions,
    ) -> SessionInfo {
        let node = self.node().await.expect("node exists while sessions run");
        let session = Arc::new(session);
        let info = SessionInfo {
            role,
            peer: session.peer().to_string(),
            peer_name: session.peer_name().map(str::to_string),
            granted: session.granted(),
            requested,
        };
        let active = Arc::new(Active {
            session: session.clone(),
            role,
            node,
            downloads: self.settings.lock().unwrap().downloads(),
            screen: Mutex::new(None),
            monitor: std::sync::atomic::AtomicU32::new(0),
            #[cfg(windows)]
            input: Mutex::new(None),
            #[cfg(windows)]
            local_mouse: Mutex::new(None),
            view_tasks: Mutex::new(Vec::new()),
            outgoing: Mutex::new(HashMap::new()),
            incoming: Mutex::new(HashMap::new()),
            next_offer: AtomicU64::new(0),
            clipboard: Mutex::new(ClipboardState::default()),
            requested,
        });
        *self.active.lock().unwrap() = Some(active.clone());
        if role == Role::Host {
            // The other side must not see (or be able to aim at) our windows.
            self.hide_from_capture(true);
            self.open_bar();
            self.spawn_local_priority(&active);
        }
        let devices = {
            let mut s = self.settings.lock().unwrap();
            s.touch_device(&info.peer, info.peer_name.as_deref());
            if let Err(e) = s.save() {
                tracing::warn!("saving device history: {e:#}");
            }
            s.devices.clone()
        };
        // Now a known device: it may ask again in restricted mode.
        self.apply_restricted(&active.node);
        self.emit("devices", devices);
        self.emit("session-started", info.clone());

        let me = self.clone();
        tauri::async_runtime::spawn(async move {
            let reason = loop {
                match active.session.recv().await {
                    Ok(Some(msg)) => {
                        if let Err(e) = me.handle(&active, msg).await {
                            tracing::warn!("message handling: {e:#}");
                        }
                    }
                    Ok(None) => break "peer disconnected".to_string(),
                    Err(e) => break format!("{e:#}"),
                }
            };
            me.end_session(&active, &reason).await;
        });
        // Runs all session long; sends only while the clipboard permission is on.
        self.spawn_clipboard_sync();
        info
    }

    async fn end_session(&self, active: &Arc<Active>, reason: &str) {
        {
            let mut slot = self.active.lock().unwrap();
            if !slot.as_ref().is_some_and(|a| Arc::ptr_eq(a, active)) {
                return; // already ended
            }
            *slot = None;
        }
        active.shutdown();
        if active.role == Role::Host {
            for label in [BAR_WINDOW, POINTER_WINDOW] {
                if let Some(w) = self.app.get_webview_window(label) {
                    let _ = w.destroy();
                }
            }
            self.hide_from_capture(false);
            // Back to where the person was before the connection.
            self.show_main();
        }
        self.emit("session-ended", reason.to_string());
    }

    /// Keep PeerDesk's own window out of every screen capture, including the
    /// one we stream: the viewer then sees what is behind it. Remote clicks on
    /// it are dropped separately by the input injector.
    fn hide_from_capture(&self, hide: bool) {
        for w in self.app.webview_windows().values() {
            exclude_from_capture(w, hide);
        }
    }

    /// The small always-on-top bar: who is connected, live permission
    /// switches, disconnect. The main window keeps its state, minimized.
    fn open_bar(&self) {
        if let Some(main) = self.app.get_webview_window("main") {
            let _ = main.minimize();
        }
        if self.app.get_webview_window(BAR_WINDOW).is_some() {
            return;
        }
        *self.bar_pos.lock().unwrap() = None;
        let (w, h) = BAR_SIZE;
        let mut b =
            WebviewWindowBuilder::new(&self.app, BAR_WINDOW, WebviewUrl::App("bar.html".into()))
                .title("PeerDesk")
                .inner_size(w, h)
                .resizable(false)
                .decorations(false)
                .transparent(true)
                .shadow(false)
                .always_on_top(true)
                .skip_taskbar(true)
                .focused(false);
        if let Ok(Some(m)) = self.app.primary_monitor() {
            let sf = m.scale_factor();
            let x = f64::from(m.position().x) / sf + (f64::from(m.size().width) / sf - w) / 2.0;
            let y = f64::from(m.position().y) / sf + 10.0;
            b = b.position(x, y);
        }
        match b.build() {
            Ok(win) => exclude_from_capture(&win, true),
            Err(e) => tracing::warn!("host bar: {e}"),
        }
    }

    /// Tuck the host bar away as a small tab at the bottom of its screen, or
    /// bring it back to where it was.
    pub fn set_bar_collapsed(&self, collapsed: bool) -> Result<()> {
        let w = self
            .app
            .get_webview_window(BAR_WINDOW)
            .context("no host bar")?;
        if collapsed {
            let m = w.current_monitor()?.context("no monitor")?;
            let mut pos = self.bar_pos.lock().unwrap();
            if pos.is_none() {
                *pos = Some(w.outer_position()?);
            }
            let sf = m.scale_factor();
            let area = m.work_area();
            let (tw, th) = BAR_TAB_SIZE;
            w.set_size(tauri::LogicalSize::new(tw, th))?;
            let x = f64::from(area.position.x) + (f64::from(area.size.width) - tw * sf) / 2.0;
            let y = f64::from(area.position.y) + f64::from(area.size.height) - th * sf;
            w.set_position(tauri::PhysicalPosition::new(x as i32, y as i32))?;
        } else {
            let (bw, bh) = BAR_SIZE;
            w.set_size(tauri::LogicalSize::new(bw, bh))?;
            if let Some(p) = self.bar_pos.lock().unwrap().take() {
                w.set_position(p)?;
            }
        }
        Ok(())
    }

    /// Draw (or hide) the viewer's pointer on our screen. Only while the viewer
    /// does not move the real cursor: no control, or the person here has the
    /// mouse for now.
    fn show_pointer(&self, a: &Active, x: f32, y: f32, visible: bool) {
        let visible = visible && (!a.session.granted().control || local_priority());
        let existing = self.app.get_webview_window(POINTER_WINDOW);
        if !visible {
            if let Some(w) = existing {
                let _ = w.emit_to(POINTER_WINDOW, "pointer-visible", false);
            }
            return;
        }
        #[cfg(windows)]
        {
            let Ok(rect) = peerdesk_input::monitor_rect(a.monitor.load(Ordering::Relaxed) as usize)
            else {
                return;
            };
            let px = rect.x + (x.clamp(0.0, 1.0) * rect.width as f32) as i32;
            let py = rect.y + (y.clamp(0.0, 1.0) * rect.height as f32) as i32;
            let w = match existing {
                Some(w) => w,
                None => {
                    // Drawn the size of the real arrow: about 5/8 of the
                    // cursor box, in logical pixels (the webview scales).
                    let h = (f64::from(cursor_base_size()) * 0.62).round();
                    let built = WebviewWindowBuilder::new(
                        &self.app,
                        POINTER_WINDOW,
                        WebviewUrl::App(format!("pointer.html?h={h}").into()),
                    )
                    .title("PeerDesk")
                    .inner_size((h * 0.7).ceil() + 4.0, h + 4.0)
                    .resizable(false)
                    .decorations(false)
                    .transparent(true)
                    .shadow(false)
                    .always_on_top(true)
                    .skip_taskbar(true)
                    .focused(false)
                    .visible(false)
                    .build();
                    let Ok(w) = built else {
                        return tracing::warn!("pointer window could not be created");
                    };
                    let _ = w.set_ignore_cursor_events(true);
                    exclude_from_capture(&w, true);
                    let _ = w.set_position(tauri::PhysicalPosition::new(px, py));
                    let _ = w.show();
                    w
                }
            };
            let _ = w.set_position(tauri::PhysicalPosition::new(px, py));
            let _ = w.emit_to(POINTER_WINDOW, "pointer-visible", true);
        }
        #[cfg(not(windows))]
        let _ = (x, y);
    }

    /// Host: pause remote input while the person here uses the mouse, and
    /// tell the viewer so it knows why nothing happens.
    fn spawn_local_priority(self: &Arc<Self>, active: &Arc<Active>) {
        #[cfg(windows)]
        {
            match peerdesk_input::LocalMouseWatch::start() {
                Ok(w) => *active.local_mouse.lock().unwrap() = Some(w),
                Err(e) => return tracing::warn!("{e:#}"),
            }
            let me = self.clone();
            let active = active.clone();
            tauri::async_runtime::spawn(async move {
                let mut busy = false;
                loop {
                    tokio::time::sleep(Duration::from_millis(150)).await;
                    let current = me
                        .active
                        .lock()
                        .unwrap()
                        .as_ref()
                        .is_some_and(|a| Arc::ptr_eq(a, &active));
                    if !current {
                        break;
                    }
                    let now =
                        active.session.granted().control && peerdesk_input::local_mouse_active();
                    if now != busy {
                        busy = now;
                        if busy && let Some(i) = active.input.lock().unwrap().as_mut() {
                            i.release_all();
                        }
                        if !busy {
                            // The viewer moves the real cursor again.
                            me.show_pointer(&active, 0.0, 0.0, false);
                        }
                        // While the person here has the mouse, the viewer
                        // must see where it is: draw it into the stream.
                        if let Some(h) = active.screen.lock().unwrap().as_mut()
                            && let Err(e) = h.set_cursor(busy || !active.session.granted().control)
                        {
                            tracing::warn!("switching the pointer in the stream: {e:#}");
                        }
                        let _ = active.session.send(&ControlMessage::HostBusy(busy)).await;
                        me.emit("local-priority", busy);
                    }
                }
            });
        }
        #[cfg(not(windows))]
        let _ = (self, active);
    }

    /// For the host bar, which opens after the session started.
    pub fn session_info(&self) -> Option<SessionInfo> {
        let a = self.active.lock().unwrap().clone()?;
        Some(SessionInfo {
            role: a.role,
            peer: a.session.peer().to_string(),
            peer_name: a.session.peer_name().map(str::to_string),
            granted: a.session.granted(),
            requested: a.requested,
        })
    }

    /// Bring the main window back (e.g. a question needs answering there).
    pub fn show_main(&self) {
        if let Some(w) = self.app.get_webview_window("main") {
            let _ = w.unminimize();
            let _ = w.show();
            let _ = w.set_focus();
        }
    }

    pub fn active(&self) -> Result<Arc<Active>> {
        self.active
            .lock()
            .unwrap()
            .clone()
            .ok_or_else(|| anyhow!("not connected"))
    }

    pub async fn disconnect(&self) -> Result<()> {
        let active = self.active()?;
        active.session.close();
        self.end_session(&active, "disconnected").await;
        Ok(())
    }

    async fn handle(self: &Arc<Self>, a: &Arc<Active>, msg: ControlMessage) -> Result<()> {
        let s = &a.session;
        match msg {
            ControlMessage::Ping { nonce } => s.send(&ControlMessage::Pong { nonce }).await?,
            // Host side.
            ControlMessage::StartScreen(req) => {
                a.monitor.store(req.monitor, Ordering::Relaxed);
                a.screen.lock().unwrap().take();
                #[cfg(windows)]
                a.input.lock().unwrap().take();
                let res = if s.granted().view {
                    ScreenHost::start(s.clone(), req, !s.granted().control)
                } else {
                    Err(anyhow!("screen viewing not permitted"))
                };
                match res {
                    Ok(h) => {
                        *a.screen.lock().unwrap() = Some(h);
                        self.emit("host-watching", true);
                    }
                    Err(e) => {
                        s.send(&ControlMessage::ScreenStopped {
                            reason: format!("{e:#}"),
                        })
                        .await?
                    }
                }
            }
            ControlMessage::StopScreen => {
                a.screen.lock().unwrap().take();
                self.emit("host-watching", false);
            }
            ControlMessage::FrameAck { seq } => {
                if let Some(h) = a.screen.lock().unwrap().as_ref() {
                    h.on_ack(seq);
                }
            }
            ControlMessage::RequestKeyframe => {
                if let Some(h) = a.screen.lock().unwrap().as_ref() {
                    h.request_keyframe();
                }
            }
            ControlMessage::Input(ev) => {
                // The person here has the mouse: the viewer's moves are not
                // applied, so show them as its pointer instead.
                if let InputEvent::MouseMove { x, y } = ev
                    && a.role == Role::Host
                    && local_priority()
                {
                    self.show_pointer(a, x, y, true);
                }
                a.apply_input(ev);
            }
            // Viewer side.
            ControlMessage::ScreenStarted(info) => self.emit("screen-info", info),
            ControlMessage::ScreenStopped { reason } => self.emit("screen-stopped", reason),
            ControlMessage::HostStats(stats) => {
                let path = s.path();
                self.emit(
                    "host-stats",
                    serde_json::json!({
                        "cpu": stats.cpu_percent,
                        "memory_mb": stats.memory_mb,
                        "target_kbps": stats.target_kbps,
                        "path": match path.kind {
                            PathKind::Direct => "direct",
                            PathKind::Relay => "relay",
                            PathKind::Unknown => "unknown",
                        },
                        "rtt_ms": path.rtt.map(|r| r.as_secs_f64() * 1000.0),
                    }),
                );
            }
            // Both sides.
            ControlMessage::Clipboard(text) => {
                if s.granted().clipboard {
                    a.clipboard.lock().unwrap().last = text.clone();
                    tauri::async_runtime::spawn_blocking(move || {
                        if let Ok(mut cb) = arboard::Clipboard::new() {
                            let _ = cb.set_text(text);
                        }
                    });
                }
            }
            ControlMessage::FileOffer(offer) => {
                if !s.granted().file_transfer {
                    s.send(&ControlMessage::FileCancel { id: offer.id }).await?;
                } else {
                    a.incoming.lock().unwrap().insert(offer.id, offer.clone());
                    // The question is asked in the main window.
                    self.show_main();
                    self.emit("file-offer", offer);
                }
            }
            ControlMessage::FileAccept { id } => self.emit("file-accepted", id),
            ControlMessage::FileCancel { id } => {
                if let Some(root) = a.outgoing.lock().unwrap().remove(&id) {
                    a.node.transfer().revoke(root);
                }
                a.incoming.lock().unwrap().remove(&id);
                self.emit("file-cancelled", id);
            }
            ControlMessage::FileDone { id } => {
                if let Some(root) = a.outgoing.lock().unwrap().remove(&id) {
                    a.node.transfer().revoke(root);
                }
                self.emit("file-delivered", id);
            }
            ControlMessage::Text(t) => self.emit("text", t),
            ControlMessage::PermissionsChanged(p) if a.role == Role::Viewer => {
                s.set_granted(p);
                self.emit("permissions", p);
            }
            ControlMessage::ViewerPointer { x, y, visible } if a.role == Role::Host => {
                self.show_pointer(a, x, y, visible);
            }
            ControlMessage::HostBusy(busy) if a.role == Role::Viewer => {
                self.emit("host-busy", busy);
            }
            _ => {}
        }
        Ok(())
    }

    // ----- viewer -----

    /// Start (or switch to another monitor) watching the host's screen.
    /// Frames go to `channel` as `[key u8][w u32][h u32][captured_us u64][annex b]`.
    pub async fn start_view(
        &self,
        monitor: u32,
        channel: Channel<InvokeResponseBody>,
    ) -> Result<()> {
        let a = self.active()?;
        anyhow::ensure!(a.role == Role::Viewer, "not viewing");
        for t in a.view_tasks.lock().unwrap().drain(..) {
            t.abort();
        }
        let settings = self.settings.lock().unwrap().clone();
        a.session
            .send(&ControlMessage::StartScreen(ScreenRequest {
                monitor,
                encoder: if settings.prefer_gpu {
                    EncoderPreference::Gpu
                } else {
                    EncoderPreference::Cpu
                },
                // WebCodecs decodes High profile.
                high_profile: true,
                audio: settings.audio,
                ..ScreenRequest::default()
            }))
            .await?;

        let session = a.session.clone();
        let video = tauri::async_runtime::spawn(async move {
            let mut rx = VideoReceiver::new(session);
            while let Ok(Some(f)) = rx.next().await {
                let h = f.header;
                let mut buf = Vec::with_capacity(17 + f.data.len());
                buf.push(u8::from(h.keyframe));
                buf.extend_from_slice(&h.width.to_le_bytes());
                buf.extend_from_slice(&h.height.to_le_bytes());
                buf.extend_from_slice(&h.captured_unix_us.to_le_bytes());
                buf.extend_from_slice(&f.data);
                if channel.send(InvokeResponseBody::Raw(buf)).is_err() {
                    break;
                }
            }
        });
        let mut tasks = vec![video];
        if settings.audio {
            tasks.push(tauri::async_runtime::spawn(play_audio(a.session.clone())));
        }
        *a.view_tasks.lock().unwrap() = tasks;
        Ok(())
    }

    /// Host: change what the viewer may do, effective immediately. Never more
    /// than the viewer asked for; viewing the screen stays on.
    pub async fn set_permissions(&self, wanted: Permissions) -> Result<Permissions> {
        let a = self.active()?;
        anyhow::ensure!(
            a.role == Role::Host,
            "only the shared side changes permissions"
        );
        let mut p = peerdesk_net::intersect(wanted, a.requested);
        p.view = a.session.granted().view;
        a.session.set_granted(p);
        if let Some(h) = a.screen.lock().unwrap().as_mut()
            && let Err(e) = h.set_cursor(!p.control || local_priority())
        {
            tracing::warn!("switching the pointer in the stream: {e:#}");
        }
        if !p.control {
            // Dropping the injector releases every key and button still held.
            #[cfg(windows)]
            a.input.lock().unwrap().take();
        } else {
            // The viewer now moves the real cursor.
            self.show_pointer(&a, 0.0, 0.0, false);
        }
        a.session
            .send(&ControlMessage::PermissionsChanged(p))
            .await?;
        self.emit("permissions", p);
        Ok(p)
    }

    pub async fn request_keyframe(&self) -> Result<()> {
        self.active()?
            .session
            .send(&ControlMessage::RequestKeyframe)
            .await
    }

    /// Viewer: where our mouse is over the remote screen (when not controlling).
    pub async fn send_pointer(&self, x: f32, y: f32, visible: bool) -> Result<()> {
        let a = self.active()?;
        anyhow::ensure!(a.role == Role::Viewer, "not viewing");
        a.session
            .send(&ControlMessage::ViewerPointer { x, y, visible })
            .await
    }

    pub async fn send_input(&self, events: Vec<InputEvent>) -> Result<()> {
        let a = self.active()?;
        for ev in events {
            a.session.send(&ControlMessage::Input(ev)).await?;
        }
        Ok(())
    }

    // ----- files -----

    pub async fn send_files(&self, paths: Vec<PathBuf>) -> Result<u64> {
        let a = self.active()?;
        anyhow::ensure!(
            a.session.granted().file_transfer,
            "file transfer not permitted"
        );
        let prepared = a
            .node
            .transfer()
            .prepare(a.session.remote(), &paths)
            .await?;
        let id = a.next_offer.fetch_add(1, Ordering::Relaxed) + 1;
        a.outgoing.lock().unwrap().insert(id, prepared.root);
        let offer = FileOffer {
            id,
            root: *prepared.root.as_bytes(),
            files: prepared
                .entries
                .iter()
                .map(|e| FileEntry {
                    name: e.name.clone(),
                    size: e.size,
                })
                .collect(),
            total_bytes: prepared.total_bytes,
        };
        self.emit("file-sending", offer.clone());
        a.session.send(&ControlMessage::FileOffer(offer)).await?;
        Ok(id)
    }

    pub async fn answer_files(self: &Arc<Self>, id: u64, accept: bool) -> Result<()> {
        let a = self.active()?;
        let offer = a
            .incoming
            .lock()
            .unwrap()
            .get(&id)
            .cloned()
            .context("unknown offer")?;
        if !accept {
            a.incoming.lock().unwrap().remove(&id);
            return a.session.send(&ControlMessage::FileCancel { id }).await;
        }
        a.session.send(&ControlMessage::FileAccept { id }).await?;
        let me = self.clone();
        tauri::async_runtime::spawn(async move {
            let res = me.download(&a, &offer).await;
            a.incoming.lock().unwrap().remove(&id);
            match res {
                Ok(paths) => {
                    let _ = a.session.send(&ControlMessage::FileDone { id }).await;
                    me.emit(
                        "file-received",
                        serde_json::json!({ "id": id, "paths": paths, "dir": a.downloads }),
                    );
                }
                Err(e) => {
                    let _ = a.session.send(&ControlMessage::FileCancel { id }).await;
                    me.emit(
                        "file-failed",
                        serde_json::json!({ "id": id, "error": format!("{e:#}") }),
                    );
                }
            }
        });
        Ok(())
    }

    async fn download(&self, a: &Arc<Active>, offer: &FileOffer) -> Result<Vec<PathBuf>> {
        let transfer = a.node.transfer();
        let root = Hash::from_bytes(offer.root);
        let id = offer.id;
        let total = offer.total_bytes;
        let done = Arc::new(AtomicU64::new(0));
        let progress = tauri::async_runtime::spawn({
            let (done, app) = (done.clone(), self.app.clone());
            async move {
                loop {
                    tokio::time::sleep(Duration::from_millis(250)).await;
                    let _ = app.emit(
                        "file-progress",
                        serde_json::json!({ "id": id, "done": done.load(Ordering::Relaxed), "total": total }),
                    );
                }
            }
        });
        let res = tokio::select! {
            r = transfer.download(a.session.remote(), root, |n| done.store(n, Ordering::Relaxed)) => r,
            _ = a.session.closed() => Err(anyhow!("peer disconnected")),
        };
        progress.abort();
        res?;
        transfer.export(root, &a.downloads).await
    }

    // ----- clipboard -----

    fn spawn_clipboard_sync(self: &Arc<Self>) {
        let me = self.clone();
        tauri::async_runtime::spawn(async move {
            // Only changes made during the session are shared, not whatever
            // was on the clipboard before.
            let initial = tauri::async_runtime::spawn_blocking(|| {
                arboard::Clipboard::new().ok()?.get_text().ok()
            })
            .await
            .ok()
            .flatten()
            .unwrap_or_default();
            if let Ok(a) = me.active() {
                a.clipboard.lock().unwrap().last = initial;
            }
            loop {
                tokio::time::sleep(Duration::from_millis(700)).await;
                let Ok(a) = me.active() else { break };
                let text = tauri::async_runtime::spawn_blocking(|| {
                    arboard::Clipboard::new().ok()?.get_text().ok()
                })
                .await
                .ok()
                .flatten();
                let Some(text) = text else { continue };
                // Large clipboards (e.g. a whole document) stay local.
                if text.is_empty() || text.len() > 60_000 {
                    continue;
                }
                let changed = {
                    let mut cb = a.clipboard.lock().unwrap();
                    let changed = cb.last != text;
                    cb.last.clone_from(&text);
                    changed
                };
                if changed
                    && a.session.granted().clipboard
                    && a.session
                        .send(&ControlMessage::Clipboard(text))
                        .await
                        .is_err()
                {
                    break;
                }
            }
        });
    }
}

impl Active {
    #[cfg(windows)]
    fn apply_input(&self, ev: InputEvent) {
        if !self.session.granted().control {
            return;
        }
        let mut guard = self.input.lock().unwrap();
        if guard.is_none() {
            match peerdesk_input::Injector::new(self.monitor.load(Ordering::Relaxed) as usize) {
                Ok(i) => *guard = Some(i),
                Err(e) => return tracing::warn!("remote input unavailable: {e:#}"),
            }
        }
        if let Err(e) = guard.as_mut().expect("set above").apply(ev) {
            tracing::debug!("input: {e:#}");
        }
    }

    #[cfg(not(windows))]
    fn apply_input(&self, _ev: InputEvent) {}

    fn shutdown(&self) {
        self.screen.lock().unwrap().take();
        #[cfg(windows)]
        self.input.lock().unwrap().take();
        #[cfg(windows)]
        self.local_mouse.lock().unwrap().take();
        for t in self.view_tasks.lock().unwrap().drain(..) {
            t.abort();
        }
        for (_, root) in self.outgoing.lock().unwrap().drain() {
            self.node.transfer().revoke(root);
        }
    }
}

/// Keep a window out of every screen capture, including the one we stream:
/// the viewer sees what is behind it. Remote clicks on it are dropped
/// separately by the input injector.
#[cfg(windows)]
#[allow(unsafe_code)]
fn exclude_from_capture(w: &WebviewWindow, hide: bool) {
    use windows::Win32::{
        Foundation::HWND,
        UI::WindowsAndMessaging::{SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE, WDA_NONE},
    };
    let Ok(hwnd) = w.hwnd() else { return };
    let affinity = if hide {
        WDA_EXCLUDEFROMCAPTURE
    } else {
        WDA_NONE
    };
    // SAFETY: a live top-level window handle owned by this process.
    if let Err(e) = unsafe { SetWindowDisplayAffinity(HWND(hwnd.0), affinity) } {
        tracing::warn!("window capture exclusion: {e}");
    }
}

#[cfg(not(windows))]
fn exclude_from_capture(_w: &WebviewWindow, _hide: bool) {}

/// Decode the host's audio datagrams and play them.
async fn play_audio(session: Arc<Session>) {
    let Ok(mut receiver) = AudioReceiver::new() else {
        return;
    };
    #[cfg(windows)]
    let Ok(playback) = peerdesk_audio::Playback::start() else {
        return tracing::warn!("no audio output device");
    };
    let mut pcm = Vec::new();
    while let Some(d) = session.recv_datagram().await {
        pcm.clear();
        if receiver.on_datagram(&d, &mut pcm).is_some() {
            #[cfg(windows)]
            playback.push(&pcm);
        }
    }
}

/// The person at this computer is using the mouse (remote input paused).
fn local_priority() -> bool {
    #[cfg(windows)]
    return peerdesk_input::local_mouse_active();
    #[cfg(not(windows))]
    false
}

/// The user's mouse pointer size at 100 % scaling (Settings > Accessibility >
/// Mouse pointer), 32 by default.
#[cfg(windows)]
#[allow(unsafe_code)]
fn cursor_base_size() -> u32 {
    use windows::{
        Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW},
        core::w,
    };
    let mut value = 0u32;
    let mut len = std::mem::size_of::<u32>() as u32;
    // SAFETY: the out pointers are valid for a DWORD of `len` bytes.
    let ok = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Control Panel\\Cursors"),
            w!("CursorBaseSize"),
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut value).cast()),
            Some(&raw mut len),
        )
    }
    .is_ok();
    if ok { value.clamp(16, 256) } else { 32 }
}

/// `KeyboardEvent.code` to an input event.
pub fn key_event(code: &str, down: bool) -> Option<InputEvent> {
    let (scancode, extended) = peerdesk_input::code_to_scancode(code)?;
    Some(InputEvent::Key {
        scancode,
        extended,
        down,
    })
}
