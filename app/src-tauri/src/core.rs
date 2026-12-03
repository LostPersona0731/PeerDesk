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
use tauri::{AppHandle, Emitter, ipc::Channel, ipc::InvokeResponseBody};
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
    pub require_password: bool,
    pub one_time_password: Option<String>,
    pub has_permanent_password: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct SessionInfo {
    pub role: Role,
    pub peer: String,
    pub granted: Permissions,
    /// What the viewer asked for: the most the host can switch on.
    pub requested: Permissions,
}

#[derive(Debug, Clone, Serialize)]
struct IncomingEvent {
    request_id: u64,
    peer: String,
    app_version: String,
    requested: Permissions,
}

pub struct Core {
    app: AppHandle,
    pub settings: Mutex<Settings>,
    node: RwLock<Option<Arc<Node>>>,
    pending: Mutex<HashMap<u64, IncomingSession>>,
    active: Mutex<Option<Arc<Active>>>,
    next_id: AtomicU64,
}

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
        Arc::new(Self {
            app,
            settings: Mutex::new(Settings::load()),
            node: RwLock::new(None),
            pending: Mutex::new(HashMap::new()),
            active: Mutex::new(None),
            next_id: AtomicU64::new(1),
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
            require_password: s.require_password,
            config_dir: identity::default_config_dir(),
        };
        let key = identity::load_or_create(&identity::default_key_path())?;
        let node = Arc::new(Node::bind(key, &identity::default_data_dir(), opts).await?);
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
        let sec = node.security();
        NodeInfo {
            id: node.id().to_string(),
            online,
            require_password: sec.require_password(),
            one_time_password: sec.require_password().then(|| sec.one_time_password()),
            has_permanent_password: sec.has_permanent_password(),
        }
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
            app_version: incoming.app_version.clone(),
            requested: incoming.requested,
        };
        self.pending.lock().unwrap().insert(request_id, incoming);
        self.emit("incoming", event);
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
        let session = incoming.accept(granted).await?;
        self.start_session(session, Role::Host, requested).await;
        Ok(())
    }

    /// Ask a peer for a session. Errors "password_required" / "wrong_password"
    /// let the UI ask for the password.
    pub async fn connect(
        self: &Arc<Self>,
        peer: &str,
        password: Option<String>,
    ) -> Result<SessionInfo> {
        if self.active.lock().unwrap().is_some() {
            bail!("already connected");
        }
        let peer: NodeId = peerdesk_net::parse_node_id(peer)?;
        let node = self.node().await?;
        let session = match node.connect(peer, password).await {
            Ok(s) => s,
            Err(e) => {
                return Err(match e.downcast_ref::<Rejected>() {
                    Some(Rejected(RejectReason::PasswordRequired)) => anyhow!("password_required"),
                    Some(Rejected(RejectReason::WrongPassword)) => anyhow!("wrong_password"),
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
            view_tasks: Mutex::new(Vec::new()),
            outgoing: Mutex::new(HashMap::new()),
            incoming: Mutex::new(HashMap::new()),
            next_offer: AtomicU64::new(0),
            clipboard: Mutex::new(ClipboardState::default()),
            requested,
        });
        *self.active.lock().unwrap() = Some(active.clone());
        if role == Role::Host {
            // The other side must not see (or be able to aim at) this window.
            self.hide_from_capture(true);
        }
        let devices = {
            let mut s = self.settings.lock().unwrap();
            s.touch_device(&info.peer);
            if let Err(e) = s.save() {
                tracing::warn!("saving device history: {e:#}");
            }
            s.devices.clone()
        };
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
        if role == Role::Host
            && let Some(node) = self.node.read().await.clone()
        {
            // The one-time password was used up: show the new one.
            let info = self.node_info_of(&node, true);
            self.emit("node", info);
        }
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
            self.hide_from_capture(false);
        }
        self.emit("session-ended", reason.to_string());
    }

    /// Keep PeerDesk's own window out of every screen capture, including the
    /// one we stream: the viewer then sees what is behind it. Remote clicks on
    /// it are dropped separately by the input injector.
    #[cfg(windows)]
    #[allow(unsafe_code)]
    fn hide_from_capture(&self, hide: bool) {
        use tauri::Manager as _;
        use windows::Win32::{
            Foundation::HWND,
            UI::WindowsAndMessaging::{SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE, WDA_NONE},
        };
        let Some(Ok(hwnd)) = self.app.get_webview_window("main").map(|w| w.hwnd()) else {
            return;
        };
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
    fn hide_from_capture(&self, _hide: bool) {}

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
            ControlMessage::Input(ev) => a.apply_input(ev),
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
            && let Err(e) = h.set_cursor(!p.control)
        {
            tracing::warn!("switching the pointer in the stream: {e:#}");
        }
        if !p.control {
            // Dropping the injector releases every key and button still held.
            #[cfg(windows)]
            a.input.lock().unwrap().take();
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
        for t in self.view_tasks.lock().unwrap().drain(..) {
            t.abort();
        }
        for (_, root) in self.outgoing.lock().unwrap().drain() {
            self.node.transfer().revoke(root);
        }
    }
}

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

/// `KeyboardEvent.code` to an input event.
pub fn key_event(code: &str, down: bool) -> Option<InputEvent> {
    let (scancode, extended) = peerdesk_input::code_to_scancode(code)?;
    Some(InputEvent::Key {
        scancode,
        extended,
        down,
    })
}
