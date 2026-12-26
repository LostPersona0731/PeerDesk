//! Session controller: owns the node, the active session and everything that
//! runs while connected. Talks to the UI through events and commands.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering},
    },
    time::{Duration, Instant, SystemTime},
};

use anyhow::{Context, Result, anyhow, bail};
use peerdesk_net::wake::{self, WakeStore};
use peerdesk_net::{
    IncomingSession, Node, NodeId, NodeOptions, PathKind, PortInUse, Rejected, RelayChoice,
    SecretKey, Session, identity,
};
#[cfg(windows)]
use peerdesk_proto::BlockedBy;
use peerdesk_proto::{
    ControlMessage, EncoderPreference, FileEntry, FileOffer, InputEvent, Permissions, RejectReason,
    ScreenRequest, can_reverse, clean_chat, knows_cursor, knows_empty_folders,
    knows_file_clipboard, knows_recording, stop_reason,
};
use peerdesk_stream::{
    audio::AudioReceiver,
    host::{NO_MONITOR, ScreenHost},
    viewer::VideoReceiver,
};
use peerdesk_transfer::Hash;
use serde::{Deserialize, Serialize};
use tauri::{
    AppHandle, Emitter, Manager as _, WebviewUrl, WebviewWindow, WebviewWindowBuilder,
    ipc::Channel, ipc::InvokeResponseBody,
};
use tokio::sync::RwLock;

#[cfg(windows)]
use crate::awake::{Awake, Resumed};
use crate::filesclip::{self, ClipState, Job, Ours, Theirs};
use crate::history::{Dir, Entry, FileState, Files, History, Outcome, What};
use crate::imageclip::{self, ImageState, Outgoing};
use crate::recorder::{self, PeerRecording, PeerState, Recorder, Recording, Shot};
use crate::settings::Settings;
use crate::textclip::{Reading, TextState};

/// Offers that may wait for an answer at once (downloads still running
/// count, they stay in `incoming` until done).
const MAX_WAITING_OFFERS: usize = 16;

/// Whether an offer from the peer is worth asking the person about. The names
/// are shown in the question, and the totals are what the download is held to.
fn check_offer(
    offer: &FileOffer,
    waiting: usize,
    id_waiting: bool,
) -> std::result::Result<(), &'static str> {
    if waiting >= MAX_WAITING_OFFERS {
        return Err("too many offers waiting");
    }
    if id_waiting {
        return Err("an offer with this id is already waiting");
    }
    if offer.files.is_empty() {
        return Err("no files");
    }
    let sum = offer
        .files
        .iter()
        .try_fold(0u64, |sum, f| sum.checked_add(f.size));
    if sum != Some(offer.total_bytes) {
        return Err("sizes do not add up");
    }
    if offer
        .files
        .iter()
        .any(|f| peerdesk_transfer::sanitize_relative(&f.name).is_none())
    {
        return Err("a file name we would not save");
    }
    Ok(())
}

/// How long this computer stays awake after waking up by itself: time to
/// connect. A session begun through unattended access keeps it up on its own.
#[cfg(windows)]
const STAY_AWAKE: Duration = Duration::from_secs(10 * 60);

/// Disk space that offers taken without asking leave free.
const KEEP_FREE: u64 = 5 << 30;

/// Whether files of `coming` bytes in all may be taken without asking, with
/// `free` bytes left on the disk.
fn leaves_room(coming: u64, free: u64) -> bool {
    coming
        .checked_add(KEEP_FREE)
        .is_some_and(|need| need <= free)
}

/// Bytes free for us on the disk of `path`, or of the nearest folder above it
/// that exists. `None`: Windows does not say.
#[cfg(windows)]
#[allow(unsafe_code)]
fn free_space(path: &std::path::Path) -> Option<u64> {
    use windows::{Win32::Storage::FileSystem::GetDiskFreeSpaceExW, core::HSTRING};
    let folder = path.ancestors().find(|p| p.is_dir())?;
    let mut free = 0u64;
    // SAFETY: the string and the number outlive the call.
    unsafe {
        GetDiskFreeSpaceExW(
            &HSTRING::from(folder.as_os_str()),
            Some(&mut free),
            None,
            None,
        )
    }
    .ok()?;
    Some(free)
}

#[cfg(not(windows))]
fn free_space(_path: &std::path::Path) -> Option<u64> {
    None
}

/// A download stopped on purpose (by either side), not a failure.
#[derive(Debug)]
struct Cancelled;

impl std::fmt::Display for Cancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("cancelled")
    }
}

impl std::error::Error for Cancelled {}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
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
    /// The UDP port direct connections arrive on; `None` in private mode.
    pub port: Option<u16>,
    /// Incognito: the made-up name we go by until it is switched off.
    pub incognito: Option<String>,
}

/// Why the network did not start; it stays offline until the next start.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum NetError {
    /// The port chosen in Settings is taken.
    PortBusy { port: u16 },
    /// Anything else.
    Failed { message: String },
}

impl NetError {
    fn of(e: &anyhow::Error) -> Self {
        match e.downcast_ref::<PortInUse>() {
            Some(&PortInUse(port)) => Self::PortBusy { port },
            None => Self::Failed {
                message: format!("{e:#}"),
            },
        }
    }
}

/// Who we are while incognito: made up when it is switched on, forgotten when
/// it is switched off, never written anywhere.
struct Ghost {
    key: SecretKey,
    name: String,
}

impl Ghost {
    fn new() -> Self {
        let key = SecretKey::generate();
        // No 0/O or 1/I to mix up.
        const ABC: &[u8; 32] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
        let tag: String = key.public().as_bytes()[28..]
            .iter()
            .map(|b| ABC[usize::from(b % 32)] as char)
            .collect();
        Self {
            key,
            name: format!("PeerDesk-{tag}"),
        }
    }
}

/// The transfer store while incognito, removed when it ends: nothing sent or
/// received then stays behind in the usual one.
fn incognito_dir() -> PathBuf {
    identity::default_data_dir().join("incognito")
}

fn forget_incognito_files() {
    match std::fs::remove_dir_all(incognito_dir()) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => tracing::warn!("removing incognito data: {e}"),
    }
}

/// Paste folders whose paths a program was given: it may read the files at any
/// later time (a browser does when it uploads them), so they stay until the next
/// start.
static HANDED_OUT: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// Where files fetched for a paste wait (a folder per announcement), next to
/// the other local data. Only what is in [`HANDED_OUT`] outlives the session.
fn paste_dir() -> PathBuf {
    identity::default_data_dir().join("paste")
}

/// Leftovers of a session that did not end well. A paste may still be reading
/// a file, so what cannot go now goes at the next start.
fn forget_paste_files() {
    remove_folder(&paste_dir());
}

fn remove_folder(dir: &std::path::Path) {
    match std::fs::remove_dir_all(dir) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => tracing::debug!("removing {}: {e}", dir.display()),
    }
}

/// Enough of an ID to tell devices apart in the troubleshooting log.
fn short(id: &str) -> String {
    id.chars().take(8).collect()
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
    /// The host may ask to swap sides ([`Core::request_reverse`]).
    pub can_reverse: bool,
    /// Host: the monitor being watched.
    pub monitor: Option<MonitorPlace>,
}

/// Which monitor, the way people count them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct MonitorPlace {
    /// 1 = the main monitor, the others from 2 on.
    number: usize,
    count: usize,
}

/// A monitor of this computer, to choose the one others may see.
#[derive(Debug, Clone, Serialize)]
pub struct ShareMonitor {
    /// For `Settings::share_monitor`.
    id: String,
    /// As in [`MonitorPlace`].
    number: usize,
    name: String,
    width: u32,
    height: u32,
}

/// The monitors connected now, the main one first.
pub fn share_monitors() -> Vec<ShareMonitor> {
    let mut list: Vec<ShareMonitor> = peerdesk_stream::host::monitors()
        .unwrap_or_default()
        .into_iter()
        .filter(|m| !m.id.is_empty())
        .map(|m| ShareMonitor {
            number: monitor_place(m.index).map_or(m.index, |p| p.number),
            id: m.id,
            name: m.name,
            width: m.width,
            height: m.height,
        })
        .collect();
    list.sort_by_key(|m| m.number);
    list
}

/// A device found on the local network.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LanDevice {
    id: String,
    name: Option<String>,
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

/// Viewer: what the host said last, for the viewer window, which opens after
/// the session started.
#[derive(Debug, Clone, Default, Serialize)]
pub struct ViewState {
    busy: bool,
    blocked: Option<peerdesk_proto::BlockedBy>,
    cursor: Option<peerdesk_proto::CursorShape>,
    /// The session goes on with the sides swapped.
    swapped: bool,
}

pub struct Core {
    app: AppHandle,
    pub settings: Mutex<Settings>,
    /// No settings existed at start-up: a fresh install.
    pub first_run: bool,
    node: RwLock<Option<Arc<Node>>>,
    /// One network start at a time (a port and a speed limit saved one right
    /// after the other, say): two at once would race for a fixed port, and the
    /// slower one would report it taken by the other.
    starting: tokio::sync::Mutex<()>,
    /// The last start failed: no node, offline.
    net_error: Mutex<Option<NetError>>,
    /// A network setting changed during a session: the node restarts with the
    /// saved settings once the session is over. Cleared by every start.
    restart_due: AtomicBool,
    pending: Mutex<HashMap<u64, IncomingSession>>,
    active: Mutex<Option<Arc<Active>>>,
    next_id: AtomicU64,
    /// Fires to give up the connection request in progress.
    cancel_connect: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
    pub history: Mutex<History>,
    /// Incognito mode: on while `Some`. Always off at start.
    incognito: Mutex<Option<Ghost>>,
    /// Computers we may switch on.
    wake: Mutex<WakeStore>,
    /// Held while telling the viewer how to wake this computer, so that of
    /// two changes at once the later one arrives last.
    wake_sending: tokio::sync::Mutex<()>,
    /// PeerDesk devices on the local network right now.
    lan: Mutex<Vec<LanDevice>>,
    /// Discovery is on but cannot run: no network here is marked as private.
    lan_blocked: AtomicBool,
    /// Keeps this computer awake for a while after it woke up by itself.
    #[cfg(windows)]
    awake: Mutex<Option<Awake>>,
    /// Counts the times it woke up: only the newest wait may end `awake`.
    wakes: AtomicU64,
    /// Counts the discovery tasks: only the newest may write `lan`.
    lan_task: AtomicU64,
    /// When the version mismatch notice was last raised.
    last_mismatch: Mutex<Option<Instant>>,
}

/// Host bar size (logical pixels).
const BAR_SIZE: (f64, f64) = (500.0, 50.0);
/// The bar is this much wider while it says that the viewer records or took
/// a screenshot.
const BAR_SIGN_WIDTH: f64 = 170.0;

/// Height the host bar grows by to show the chat under it (logical pixels).
const BAR_CHAT_HEIGHT: f64 = 300.0;

/// Chat messages kept per session; older ones drop off.
const CHAT_KEEP: usize = 200;

/// At most this many messages from the peer per [`CHAT_BURST_WINDOW`]; more
/// are dropped, so a modified peer cannot flood the screen with them.
const CHAT_BURST: usize = 20;
const CHAT_BURST_WINDOW: Duration = Duration::from_secs(10);

/// One chat message, as the windows show it.
#[derive(Debug, Clone, Serialize)]
pub struct ChatMessage {
    /// Counts up from 0 in each session: a window that loads the chat so far
    /// while new messages come in shows each one once.
    pub id: u64,
    /// We sent it.
    pub mine: bool,
    pub text: String,
    /// Unix time in milliseconds.
    pub at: u64,
}

/// A session's chat. Only in memory: it goes when the session ends.
#[derive(Default)]
struct Chat {
    log: VecDeque<ChatMessage>,
    next_id: u64,
    /// When the peer's latest messages came in, to drop a flood.
    recent: VecDeque<Instant>,
}

impl Chat {
    /// Add a message we sent (already cleaned).
    fn sent(&mut self, text: String) -> ChatMessage {
        self.push(true, text)
    }

    /// Add a message from the peer, unless it is part of a flood or nothing
    /// is left of it after cleaning.
    fn received(&mut self, text: &str, now: Instant) -> Option<ChatMessage> {
        while self
            .recent
            .front()
            .is_some_and(|t| now.duration_since(*t) >= CHAT_BURST_WINDOW)
        {
            self.recent.pop_front();
        }
        if self.recent.len() >= CHAT_BURST {
            return None;
        }
        let text = clean_chat(text)?;
        self.recent.push_back(now);
        Some(self.push(false, text))
    }

    fn push(&mut self, mine: bool, text: String) -> ChatMessage {
        let at = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        let m = ChatMessage {
            id: self.next_id,
            mine,
            text,
            at,
        };
        self.next_id += 1;
        if self.log.len() == CHAT_KEEP {
            self.log.pop_front();
        }
        self.log.push_back(m.clone());
        m
    }
}

/// Window labels: the small bar shown while someone is connected to us, and
/// the viewer's pointer drawn on our screen.
pub const BAR_WINDOW: &str = "hostbar";
/// The other side's screen while we watch it (screen.html).
pub const VIEW_WINDOW: &str = "screen";
const POINTER_WINDOW: &str = "pointer";

/// After this many "no" to swapping sides the other side's further requests
/// are turned down without asking the person again.
const REVERSE_DECLINES: u32 = 2;
/// A request to swap sides nobody answered counts as a "no" after this.
const REVERSE_WAIT: Duration = Duration::from_secs(60);
/// After a "no", the next request to swap sides is only shown this much later.
const REVERSE_GAP: Duration = Duration::from_secs(10);

/// The bar's name on its taskbar button.
pub fn bar_title() -> &'static str {
    crate::i18n::t(crate::i18n::Text::BarTitle)
}

/// The one connected session.
pub struct Active {
    pub session: Arc<Session>,
    pub role: Role,
    node: Arc<Node>,
    downloads: PathBuf,
    // Host side.
    screen: Mutex<Option<ScreenHost>>,
    /// The monitor shared (0 = main screen, [`NO_MONITOR`] = none now); the
    /// screen host changes it when the shared one goes away.
    monitor: Arc<std::sync::atomic::AtomicU32>,
    /// What the viewer last asked to see, until it stops watching.
    request: Mutex<Option<ScreenRequest>>,
    #[cfg(windows)]
    input: Mutex<Option<peerdesk_input::Injector>>,
    /// Notices the person at this computer using the mouse or keyboard.
    #[cfg(windows)]
    local_input: Mutex<Option<peerdesk_input::LocalInputWatch>>,
    /// The desktop picture is hidden for this session (wallpaper.rs).
    wallpaper: Mutex<bool>,
    /// The viewer has full access (`Settings::full_access_for` it when the
    /// session began, and still is).
    full_access: AtomicBool,
    /// This session no longer wants the administrator helper (`admin.rs`).
    helper_done: Mutex<bool>,
    // Viewer side.
    /// The last input went to the other side; see [`Core::send_input`].
    sending: AtomicBool,
    /// Viewer: handle of the viewer window; 0 until it is there.
    view_window: AtomicIsize,
    /// Viewer: a question took the person from the viewer window.
    left_view: AtomicBool,
    view: Mutex<ViewState>,
    view_tasks: Mutex<Vec<tauri::async_runtime::JoinHandle<()>>>,
    /// Takes the Windows key and other system shortcuts while we control.
    #[cfg(windows)]
    key_grab: Mutex<Option<crate::keygrab::Helper>>,
    // Files, both directions.
    outgoing: Mutex<HashMap<u64, Hash>>,
    incoming: Mutex<HashMap<u64, FileOffer>>,
    /// Offers, both ways, that carry a paste of the shared clipboard: they
    /// hang on that permission, not on the one for file transfer.
    pasting: Mutex<HashSet<u64>>,
    /// Downloads in progress; firing one stops it.
    downloading: Mutex<HashMap<u64, tokio::sync::oneshot::Sender<()>>>,
    next_offer: AtomicU64,
    clipboard: Mutex<ClipboardState>,
    /// Held by the text poll from before it reads the clipboard until after it
    /// compared (never while sending), and by a text from the peer while it
    /// is put there: the two cannot interleave.
    text_gate: tokio::sync::Mutex<()>,
    chat: Mutex<Chat>,
    /// What the viewer asked for; the host never grants more.
    requested: Permissions,
    /// Its entry in the history; 0 = not recorded (incognito).
    history: AtomicU64,
    /// The peer knows how to swap sides.
    can_reverse: bool,
    /// The peer knows `ControlMessage::Cursor`.
    knows_cursor: AtomicBool,
    /// Swapping sides was asked for and not answered yet: by us (host), or
    /// by the peer (viewer).
    reverse_asked: AtomicBool,
    /// Viewer: counts the peer's requests to swap sides, so that the wait for
    /// an answer ends the request it began with and no later one.
    reverse_seq: AtomicU64,
    /// Viewer: how often the person said no to swapping sides, and when last.
    reverse_refused: Mutex<(u32, Option<Instant>)>,
    /// This side of the session is over: it ended, or the sides were swapped
    /// and another `Active` carries the session on. See [`Active::granted`].
    over: AtomicBool,
    /// Held while the session lasts, if nobody is at this computer.
    #[cfg(windows)]
    awake: Mutex<Option<Awake>>,
    /// The session began through unattended access: nobody is at this
    /// computer to answer questions, so file offers are taken as they come.
    unattended: bool,
    /// The shared file clipboard: what each side copied (filesclip.rs).
    clip: Mutex<ClipState>,
    /// The peer knows the messages for copied files: its version says so
    /// (sharing side), or it sent one (viewer).
    files_clip: AtomicBool,
    /// It takes empty folders among them (known the same way).
    folders_clip: AtomicBool,
    /// The peer knows the messages for recordings and screenshots: its
    /// version says so (sharing side), or it sent a `ProtectView` (viewer).
    knows_recording: AtomicBool,
    /// The shared picture clipboard (imageclip.rs). Never held together with
    /// `clip`, across an await, or while calling into the clipboard crate.
    image: Mutex<ImageState>,
    /// The turn to unpack a picture of the peer's: one at a time, however
    /// many it announces.
    image_turn: Arc<tokio::sync::Mutex<()>>,
    /// Viewer: our recording. Never held across an await.
    recording: Mutex<Recording>,
    next_recording: std::sync::atomic::AtomicU32,
    /// Viewer: the screenshot asked for. Never held across an await.
    shot: Mutex<Shot>,
    /// Host: the viewer's recording of this screen. Never held across an await.
    peer_recording: Mutex<PeerRecording>,
}

#[derive(Default)]
struct ClipboardState {
    text: TextState,
    /// Texts from the peer are numbered; only the latest is put on the clipboard.
    received: u64,
}

impl Core {
    pub fn new(app: AppHandle) -> Arc<Self> {
        let (settings, first_run) = Settings::load();
        // Passwords are gone (restricted mode replaced them): drop the hash
        // an older version may have left behind.
        let _ = std::fs::remove_file(identity::default_config_dir().join("password"));
        // Left over if PeerDesk stopped while incognito; it starts off.
        forget_incognito_files();
        forget_paste_files();
        Arc::new(Self {
            app,
            settings: Mutex::new(settings),
            first_run,
            node: RwLock::new(None),
            starting: tokio::sync::Mutex::new(()),
            net_error: Mutex::new(None),
            restart_due: AtomicBool::new(false),
            pending: Mutex::new(HashMap::new()),
            active: Mutex::new(None),
            next_id: AtomicU64::new(1),
            cancel_connect: Mutex::new(None),
            history: Mutex::new(History::load()),
            incognito: Mutex::new(None),
            wake: Mutex::new(WakeStore::load(
                &identity::default_config_dir().join("wake.dat"),
            )),
            wake_sending: tokio::sync::Mutex::new(()),
            lan: Mutex::new(Vec::new()),
            lan_blocked: AtomicBool::new(false),
            #[cfg(windows)]
            awake: Mutex::new(None),
            wakes: AtomicU64::new(0),
            lan_task: AtomicU64::new(0),
            last_mismatch: Mutex::new(None),
        })
    }

    pub fn is_incognito(&self) -> bool {
        self.incognito.lock().unwrap().is_some()
    }

    /// The name we introduce ourselves with.
    fn my_name(&self) -> Option<String> {
        if let Some(g) = self.incognito.lock().unwrap().as_ref() {
            return Some(g.name.clone());
        }
        self.settings.lock().unwrap().my_name()
    }

    /// Add a history entry, unless incognito.
    fn record(&self, e: Entry) -> u64 {
        if self.is_incognito() {
            return 0;
        }
        let id = self.history.lock().unwrap().add(e);
        self.emit("history-changed", ());
        id
    }

    /// Note something in the running session's history entry.
    fn note(&self, a: &Active, f: impl FnOnce(&mut Entry)) {
        let id = a.history.load(Ordering::Relaxed);
        if id != 0 && self.history.lock().unwrap().update(id, f) {
            self.emit("history-changed", ());
        }
    }

    /// Files of offer `offer` going `dir` came to `state`.
    fn note_files(&self, a: &Active, dir: Dir, offer: u64, state: FileState) {
        self.note(a, |e| {
            if let Some(f) = e.files_mut(dir, offer) {
                f.set(state);
            }
        });
    }

    /// A connection request that never became a session.
    fn record_request(
        &self,
        role: Role,
        peer: &str,
        name: Option<&str>,
        requested: Permissions,
        outcome: Outcome,
        reason: &str,
    ) {
        tracing::info!("request {role:?} {}: {outcome:?} {reason}", short(peer));
        let mut e = Entry::new(role, peer, name, outcome);
        e.requested = requested;
        e.reason = reason.to_string();
        self.record(e);
    }

    fn emit<S: Serialize + Clone>(&self, event: &str, payload: S) {
        if let Err(e) = self.app.emit(event, payload) {
            tracing::warn!("emit {event}: {e}");
        }
    }

    /// (Re)start the node with the current settings. When that fails (the
    /// port chosen in Settings is taken, say), the network stays offline and
    /// the UI hears why (`node-error`, [`Self::net_error`]).
    pub async fn start_node(self: &Arc<Self>) -> Result<NodeInfo> {
        let _one = self.starting.lock().await;
        // Whatever was saved so far is what this start uses.
        self.restart_due.store(false, Ordering::Relaxed);
        let result = self.start().await;
        let error = result.as_ref().err().map(NetError::of);
        *self.net_error.lock().unwrap() = error.clone();
        if let Some(error) = error {
            self.emit("node-error", error);
        }
        result
    }

    /// Why the last start failed, while the network is offline because of it.
    pub fn net_error(&self) -> Option<NetError> {
        self.net_error.lock().unwrap().clone()
    }

    async fn start(self: &Arc<Self>) -> Result<NodeInfo> {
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
            port: s.port,
        };
        let ghost = self
            .incognito
            .lock()
            .unwrap()
            .as_ref()
            .map(|g| g.key.clone());
        let (key, data) = match ghost {
            Some(key) => (key, incognito_dir()),
            None => (
                identity::load_or_create(&identity::default_key_path())?,
                identity::default_data_dir(),
            ),
        };
        let node = Arc::new(Node::bind(key, &data, opts).await?);
        self.apply_restricted(&node);
        *self.node.write().await = Some(node.clone());
        self.spawn_lan(&node);

        let me = self.clone();
        let accept_node = node.clone();
        tauri::async_runtime::spawn(async move {
            while let Some(incoming) = accept_node.accept().await {
                me.on_incoming(incoming);
            }
        });

        let me = self.clone();
        let mismatch_node = node.clone();
        tauri::async_runtime::spawn(async move {
            while let Some(peer) = mismatch_node.incompatible().await {
                me.on_version_mismatch(&peer.to_string());
            }
        });

        let online = node.wait_online(Duration::from_secs(8)).await;
        let info = self.node_info_of(&node, online);
        tracing::info!("node {} up, online: {online}", short(&info.id));
        self.emit("node", info.clone());
        Ok(info)
    }

    // ----- local network -----

    /// The devices on the local network, for a page that opens later.
    pub fn lan_devices(&self) -> Vec<LanDevice> {
        self.lan.lock().unwrap().clone()
    }

    /// Show the devices `task` found, unless a newer discovery task runs:
    /// one from before an ID change would list our own new ID as a stranger.
    fn set_lan(&self, task: u64, found: Vec<peerdesk_net::lan::LanDevice>) -> bool {
        let found: Vec<_> = found
            .into_iter()
            .map(|d| LanDevice {
                id: d.id.to_string(),
                name: d.name,
            })
            .collect();
        {
            let mut lan = self.lan.lock().unwrap();
            if self.lan_task.load(Ordering::SeqCst) != task {
                return false;
            }
            *lan = found.clone();
        }
        self.emit("lan-devices", found);
        true
    }

    /// No discovery task may write the list any more, and it is empty: the
    /// network stopped or starts anew. Returns the number for a new task.
    fn reset_lan(&self) -> u64 {
        let task = {
            let mut lan = self.lan.lock().unwrap();
            lan.clear();
            self.lan_task.fetch_add(1, Ordering::SeqCst) + 1
        };
        self.emit("lan-devices", Vec::<LanDevice>::new());
        self.set_lan_blocked(task, false);
        task
    }

    /// Whether discovery cannot run because no network is marked as private,
    /// for a page that opens later (`lan-blocked` tells changes).
    pub fn lan_blocked(&self) -> bool {
        self.lan_blocked.load(Ordering::SeqCst)
    }

    /// Of an older discovery task nothing is taken (as in [`Self::set_lan`]).
    fn set_lan_blocked(&self, task: u64, blocked: bool) {
        {
            let _one = self.lan.lock().unwrap();
            if self.lan_task.load(Ordering::SeqCst) != task
                || self.lan_blocked.swap(blocked, Ordering::SeqCst) == blocked
            {
                return;
            }
        }
        self.emit("lan-blocked", blocked);
    }

    /// Look for devices on the local network, and let them find this one,
    /// for as long as `node` is the one running and the setting is on.
    /// Only on networks marked as private in Windows.
    fn spawn_lan(self: &Arc<Self>, node: &Arc<Node>) {
        use peerdesk_net::lan::{ANNOUNCE_EVERY, Lan, Networks, networks};
        /// The page hears of changes at most this often, however fast
        /// announcements come in: each one redraws the device cards.
        const SHOW_EVERY: Duration = Duration::from_secs(1);
        let task = self.reset_lan();
        let me = self.clone();
        let id = node.id();
        // Weak: a fixed port is only free again once the last handle is gone.
        let node = Arc::downgrade(node);
        tauri::async_runtime::spawn(async move {
            let mut lan: Option<Lan> = None;
            let mut found = None;
            let mut tick = tokio::time::interval(ANNOUNCE_EVERY);
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            let mut show = tokio::time::interval(SHOW_EVERY);
            show.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                let heard = async {
                    match lan.as_mut() {
                        Some(l) => l.changed().await,
                        None => std::future::pending().await,
                    }
                };
                tokio::select! {
                    list = heard => {
                        if list.is_some() {
                            found = list;
                        }
                        continue;
                    }
                    _ = show.tick() => {
                        if let Some(list) = found.take()
                            && !me.set_lan(task, list)
                        {
                            break;
                        }
                        continue;
                    }
                    _ = tick.tick() => {}
                }
                let Some(node) = node.upgrade() else { break };
                let current = me.node.read().await.clone();
                if !current.is_some_and(|n| Arc::ptr_eq(&n, &node)) {
                    break;
                }
                let (on, hidden, named) = {
                    let s = me.settings.lock().unwrap();
                    (s.lan_discovery, s.private_mode, s.name_set)
                };
                // Asking Windows takes COM: not on this thread.
                let around = match on {
                    true => tauri::async_runtime::spawn_blocking(networks)
                        .await
                        .unwrap_or_default(),
                    false => Networks::default(),
                };
                me.set_lan_blocked(task, around.only_others());
                let ours = around.private;
                // Switched off, or on no private network (in a café, say):
                // not even the port stays open.
                if ours.is_empty() {
                    if lan.take().is_some() {
                        found = None;
                        if !me.set_lan(task, Vec::new()) {
                            break;
                        }
                    }
                    continue;
                }
                if lan.is_none() {
                    match Lan::bind(id) {
                        Ok(l) => lan = Some(l),
                        Err(e) => {
                            tracing::debug!("local network discovery: {e:#}");
                            continue;
                        }
                    }
                }
                let l = lan.as_mut().expect("bound above");
                l.listen_on(&ours);
                if let Some(left) = l.expire() {
                    found = Some(left);
                }
                // An announcement shows our IP address next to our ID; and
                // not before the person was asked what this device is called.
                if !hidden && named && !me.is_incognito() {
                    let name = me.my_name();
                    if let Err(e) = l.announce(node.secret_key(), name.as_deref()).await {
                        tracing::debug!("local network announcement: {e:#}");
                    }
                }
            }
        });
    }

    fn node_info_of(&self, node: &Node, online: bool) -> NodeInfo {
        NodeInfo {
            id: node.id().to_string(),
            online,
            port: node.port(),
            incognito: self
                .incognito
                .lock()
                .unwrap()
                .as_ref()
                .map(|g| g.name.clone()),
        }
    }

    /// Restricted mode: only devices in our list may send requests.
    fn apply_restricted(&self, node: &Node) {
        // Both sets come from the same device list under one lock, so the
        // allow-list and the "known" set always change together.
        let (allowed, known) = {
            let s = self.settings.lock().unwrap();
            let known: HashSet<_> = s
                .devices
                .iter()
                .filter_map(|d| peerdesk_net::parse_node_id(&d.id).ok())
                .collect();
            (s.restricted.then(|| known.clone()), known)
        };
        node.security().set_allowed(allowed);
        node.security().set_known(known);
    }

    /// Settings or the device list changed: update the doorbell's allow-list.
    pub async fn sync_restricted(&self) {
        if let Some(node) = self.node.read().await.clone() {
            self.apply_restricted(&node);
        }
    }

    /// Stop the node so that it can come back under another ID: nobody may be
    /// connected, connecting or waiting for an answer on the old one.
    async fn stop_node(&self) -> Result<()> {
        if self.active.lock().unwrap().is_some() {
            bail!("already connected");
        }
        self.cancel_connect();
        for (_, mut incoming) in self.pending.lock().unwrap().drain() {
            tauri::async_runtime::spawn(async move {
                incoming.reject(RejectReason::UserDeclined).await;
            });
        }
        if let Some(old) = self.node.write().await.take() {
            old.close().await;
        }
        // Whoever was found is not shown without a network; a new one that
        // starts looks again.
        self.reset_lan();
        Ok(())
    }

    /// Throw the ID away and start with a new one. Whoever knew the old ID
    /// can no longer reach this device at all. While incognito only the
    /// throwaway one (and its name) is replaced.
    pub async fn regenerate_id(self: &Arc<Self>) -> Result<NodeInfo> {
        self.stop_node().await?;
        let ghost = {
            let mut g = self.incognito.lock().unwrap();
            if g.is_some() {
                *g = Some(Ghost::new());
            }
            g.as_ref().map(|g| g.name.clone())
        };
        if ghost.is_some() {
            forget_incognito_files();
            self.emit("incognito", ghost);
        } else {
            identity::regenerate(&identity::default_key_path())?;
        }
        self.start_node().await
    }

    /// Incognito on: a throwaway ID and name, new every time, and nothing
    /// recorded (history, device list, troubleshooting log). Off: back to
    /// the usual ID and name, with nothing left of the incognito spell.
    pub async fn set_incognito(self: &Arc<Self>, on: bool) -> Result<NodeInfo> {
        if on == self.is_incognito()
            && let Some(info) = self.node_info().await
        {
            return Ok(info);
        }
        // The log stays shut while switching either way: nothing in it may
        // tell that incognito was ever on, not even the node restarting.
        crate::logfile::pause(true);
        let switched = self.switch_incognito(on).await;
        crate::logfile::pause(self.is_incognito());
        switched
    }

    async fn switch_incognito(self: &Arc<Self>, on: bool) -> Result<NodeInfo> {
        self.stop_node().await?;
        let ghost = on.then(Ghost::new);
        let name = ghost.as_ref().map(|g| g.name.clone());
        *self.incognito.lock().unwrap() = ghost;
        forget_incognito_files();
        // Before the node is back (which may fail): the UI shows the mode.
        self.emit("incognito", name);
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

    /// A device asked to connect with a version we cannot talk to: tell the
    /// user, at most once a minute, and never in the middle of a session.
    fn on_version_mismatch(&self, peer: &str) {
        if self.active.lock().unwrap().is_some() {
            return;
        }
        {
            let mut last = self.last_mismatch.lock().unwrap();
            let now = Instant::now();
            if last.is_some_and(|t| now.duration_since(t) < Duration::from_secs(60)) {
                return;
            }
            *last = Some(now);
        }
        tracing::info!("{} asked to connect with another version", short(peer));
        self.show_main();
        self.emit("version-mismatch", ());
    }

    fn on_incoming(self: &Arc<Self>, mut incoming: IncomingSession) {
        if self.active.lock().unwrap().is_some() {
            // One session at a time.
            tauri::async_runtime::spawn(async move {
                incoming.reject(RejectReason::UserDeclined).await;
            });
            return;
        }
        // Unattended access: a device the user listed for it gets in without
        // a question, with at most what was allowed for it. Its identity is
        // the key behind its ID, so nobody else can pose as it.
        let peer = incoming.peer().to_string();
        // Incognito: everyone is asked (the device list is not even shown).
        let allowed = if self.is_incognito() {
            None
        } else {
            self.settings.lock().unwrap().unattended_for(&peer)
        };
        if let Some(allowed) = allowed {
            let me = self.clone();
            tauri::async_runtime::spawn(async move {
                // Another session may have begun since the check above.
                if me.active.lock().unwrap().is_some() {
                    incoming.reject(RejectReason::UserDeclined).await;
                    return;
                }
                let requested = incoming.requested;
                let granted = peerdesk_net::intersect(allowed, requested);
                let name = me.my_name();
                let started = match incoming.accept(granted, name).await {
                    Ok(session) => me.start_session(session, Role::Host, requested, true).await,
                    Err(e) => Err(e),
                };
                match started {
                    Ok(_) => {
                        tracing::info!("unattended session from {}", short(&peer));
                        me.emit("unattended-session", peer);
                    }
                    Err(e) => tracing::warn!("unattended session failed: {e:#}"),
                }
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
        // Who is on the device list, taken before the pending lock so that
        // the two locks are never held together.
        let on_list: HashSet<String> = self
            .settings
            .lock()
            .unwrap()
            .devices
            .iter()
            .map(|d| d.id.clone())
            .collect();
        let verdict = {
            let mut pending = self.pending.lock().unwrap();
            let waiting: Vec<Waiting> = pending
                .iter()
                .map(|(id, w)| {
                    let peer = w.peer().to_string();
                    Waiting {
                        id: *id,
                        known: on_list.contains(&peer),
                        peer,
                    }
                })
                .collect();
            match admit(&waiting, &peer, on_list.contains(&peer)) {
                Admission::Refuse => Err(incoming),
                Admission::Admit { replaces } => {
                    let older = replaces.and_then(|id| pending.remove(&id).map(|o| (id, o)));
                    pending.insert(request_id, incoming);
                    Ok(older)
                }
            }
        };
        let older = match verdict {
            Ok(older) => older,
            Err(mut incoming) => {
                // Too many strangers waiting: nothing to show, nothing to record.
                tauri::async_runtime::spawn(async move {
                    incoming.reject(RejectReason::RateLimited).await;
                });
                return;
            }
        };
        if let Some((old_id, mut old)) = older {
            // The same device asked again (cancel and retry, say): its older
            // question is closed, and the new one takes its place.
            self.emit("incoming-cancelled", old_id);
            tauri::async_runtime::spawn(async move {
                old.reject(RejectReason::UserDeclined).await;
            });
        }
        // Started minimized with Windows or just tucked away: bring the
        // question to the front so the request is not missed.
        self.show_main();
        let (name, requested) = (event.name.clone(), event.requested);
        self.emit("incoming", event);
        // The requester may give up before we answer, or never answer
        // at all: close the question in both cases.
        let me = self.clone();
        tauri::async_runtime::spawn(async move {
            tokio::select! {
                _ = gone => {}
                // A little after the requester's own wait ran out.
                _ = tokio::time::sleep(peerdesk_net::APPROVAL_TIMEOUT + Duration::from_secs(5)) => {}
            }
            me.request_missed(request_id, &peer, name.as_deref(), requested);
        });
    }

    /// A waiting request went away unanswered (its sender left or stopped
    /// waiting): close its question and note it as missed. A request that was
    /// answered meanwhile is no longer in the list and is left alone.
    fn request_missed(
        &self,
        request_id: u64,
        peer: &str,
        name: Option<&str>,
        requested: Permissions,
    ) {
        if self.pending.lock().unwrap().remove(&request_id).is_some() {
            self.emit("incoming-cancelled", request_id);
            self.record_request(Role::Host, peer, name, requested, Outcome::Missed, "");
        }
    }

    /// A session began: requests still waiting can no longer be answered
    /// "yes". They are turned down like one that arrives during a session,
    /// and their questions close.
    fn turn_down_waiting(&self) {
        let waiting: Vec<_> = self.pending.lock().unwrap().drain().collect();
        for (id, mut incoming) in waiting {
            self.emit("incoming-cancelled", id);
            tauri::async_runtime::spawn(async move {
                incoming.reject(RejectReason::UserDeclined).await;
            });
        }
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
            self.record_request(
                Role::Host,
                &incoming.peer().to_string(),
                incoming.name.as_deref(),
                incoming.requested,
                Outcome::Declined,
                "",
            );
            incoming.reject(RejectReason::UserDeclined).await;
            return Ok(());
        };
        // The question may have stayed open while another session began
        // (an unattended one, say).
        if self.active.lock().unwrap().is_some() {
            incoming.reject(RejectReason::UserDeclined).await;
            bail!("already connected");
        }
        let requested = incoming.requested;
        let granted = peerdesk_net::intersect(grant, requested);
        let name = self.my_name();
        let session = incoming.accept(granted, name).await?;
        self.start_session(session, Role::Host, requested, false)
            .await?;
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
        let name = self.my_name();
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
                let code = match e.downcast_ref::<Rejected>() {
                    Some(Rejected(RejectReason::NotAllowed)) => Some("not_allowed"),
                    Some(Rejected(RejectReason::UserDeclined)) => Some("declined"),
                    Some(Rejected(RejectReason::RateLimited)) => Some("rate_limited"),
                    Some(Rejected(RejectReason::IncompatibleVersion)) => Some("incompatible"),
                    _ => None,
                };
                let outcome = if code == Some("declined") {
                    Outcome::Declined
                } else {
                    Outcome::Failed
                };
                // Network errors go unrecorded word for word: just that it failed.
                let reason = code.unwrap_or("failed");
                self.record_request(
                    Role::Viewer,
                    &peer.to_string(),
                    None,
                    Permissions::FULL,
                    outcome,
                    reason,
                );
                return Err(code.map_or(e, |c| anyhow!(c)));
            }
        };
        self.start_session(session, Role::Viewer, Permissions::FULL, false)
            .await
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
        unattended: bool,
    ) -> Result<SessionInfo> {
        let node = self.node().await.expect("node exists while sessions run");
        let session = Arc::new(session);
        let can_reverse = session.peer_version().is_some_and(can_reverse);
        let knows_cursor = session.peer_version().is_some_and(knows_cursor);
        let knows_files = session.peer_version().is_some_and(knows_file_clipboard);
        let knows_folders = session.peer_version().is_some_and(knows_empty_folders);
        let knows_recording = session.peer_version().is_some_and(knows_recording);
        let (downloads, limited) = {
            let s = self.settings.lock().unwrap();
            (s.downloads(), s.only_monitor().is_some())
        };
        let mut active = Active::new(
            session.clone(),
            role,
            node,
            downloads,
            requested,
            can_reverse,
            limited,
        );
        active.knows_cursor = AtomicBool::new(knows_cursor);
        active.files_clip = AtomicBool::new(knows_files);
        active.folders_clip = AtomicBool::new(knows_folders);
        active.knows_recording = AtomicBool::new(knows_recording);
        active.unattended = unattended;
        #[cfg(windows)]
        if unattended && role == Role::Host {
            // Only watching does not count as use: Windows would go to sleep.
            active.awake = Mutex::new(Awake::hold());
        }
        let active = Arc::new(active);
        // One session at a time, claimed in one step: a second session that
        // got in alongside would run on unseen, outside the bar and the
        // disconnect button.
        let claimed = {
            let mut slot = self.active.lock().unwrap();
            let free = slot.is_none();
            if free {
                *slot = Some(active.clone());
            }
            free
        };
        if !claimed {
            session.close();
            bail!("already connected");
        }
        // Those still waiting for an answer cannot get one now.
        self.turn_down_waiting();
        let info = self.open_session(&active, unattended);
        if knows_files {
            // Nothing copied yet: this only tells the viewer, which does not
            // learn our version, that it may announce copied files to us, and
            // with `cut` empty folders (see `knows_empty_folders`).
            let hello = ControlMessage::ClipboardFiles {
                seq: 0,
                cut: true,
                files: Vec::new(),
            };
            if let Err(e) = session.send(&hello).await {
                tracing::debug!("file clipboard greeting: {e:#}");
            }
        }
        self.send_protection(&active).await;
        self.sync_wake();

        let me = self.clone();
        tauri::async_runtime::spawn(async move {
            let reason = loop {
                let msg = session.recv().await;
                // Swapping sides puts another `Active` around this session.
                let Some(active) = me.active_of(&session) else {
                    return; // ended here already
                };
                match msg {
                    Ok(Some(msg)) => {
                        if let Err(e) = me.handle(&active, msg).await {
                            tracing::warn!("message handling: {e:#}");
                        }
                    }
                    Ok(None) => break "peer disconnected".to_string(),
                    Err(e) => break format!("{e:#}"),
                }
            };
            if let Some(active) = me.active_of(&session) {
                me.end_session(&active, &reason).await;
            }
        });
        Ok(info)
    }

    /// The running session, if it is this one.
    fn active_of(&self, session: &Arc<Session>) -> Option<Arc<Active>> {
        let a = self.active.lock().unwrap().clone()?;
        Arc::ptr_eq(&a.session, session).then_some(a)
    }

    /// Everything around a session that just took the slot: windows, history,
    /// device list, the UI.
    fn open_session(self: &Arc<Self>, active: &Arc<Active>, unattended: bool) -> SessionInfo {
        let info = active.info();
        let (role, requested) = (active.role, active.requested);
        if role == Role::Host {
            // Incognito, the device list counts for nothing.
            let full =
                !self.is_incognito() && self.settings.lock().unwrap().full_access_for(&info.peer);
            active.full_access.store(full, Ordering::Relaxed);
            if full {
                tracing::info!("the viewer has full access");
                self.start_admin_helper(active);
            }
            // The other side must not see (or be able to aim at) our windows,
            // unless it has full access.
            self.hide_from_capture(true);
            // Before the first frame: a plain desktop streams sharper.
            if info.granted.view && self.settings.lock().unwrap().hide_wallpaper {
                // As in set_hide_wallpaper: not once ended (end_session took
                // the flag already), and the flag and the order of the asks
                // go together.
                let mut hidden = active.wallpaper.lock().unwrap();
                if self.is_current(active) {
                    *hidden = true;
                    crate::wallpaper::hide();
                }
            }
            self.open_bar();
            self.spawn_host_watch(active);
            self.spawn_cursor_watch(active);
        }
        tracing::info!(
            "session with {} as {role:?}, granted {:?}",
            short(&info.peer),
            info.granted
        );
        let mut entry = Entry::new(
            role,
            &info.peer,
            info.peer_name.as_deref(),
            Outcome::Session,
        );
        entry.requested = requested;
        entry.granted = info.granted;
        entry.unattended = unattended;
        active.history.store(self.record(entry), Ordering::Relaxed);
        // Incognito leaves the device list as it was.
        let incognito = self.is_incognito();
        let (devices, shown) = {
            let mut s = self.settings.lock().unwrap();
            let devices = (!incognito).then(|| {
                s.touch_device(&info.peer, info.peer_name.as_deref());
                if let Err(e) = s.save() {
                    tracing::warn!("saving device history: {e:#}");
                }
                s.devices.clone()
            });
            let shown = match &info.peer_name {
                Some(n) if incognito => n.clone(),
                _ => s.display_name(&info.peer),
            };
            (devices, shown)
        };
        // Not under the settings lock: the tray waits for the main thread,
        // which may be waiting for that lock (a settings command, say).
        crate::tray::set_connected(&self.app, Some(&shown));
        if role == Role::Viewer {
            self.open_view(active, &shown);
        }
        if let Some(devices) = devices {
            // Now a known device: it may ask again in restricted mode.
            self.apply_restricted(&active.node);
            self.emit("devices", devices);
        }
        self.emit("session-started", info.clone());
        self.start_file_clipboard(active);
        self.spawn_image_server(active);
        // Runs as long as this side of the session; sends only while the
        // clipboard permission is on.
        self.spawn_clipboard_sync(active);
        // Ended while this ran (the other side left in the middle of a swap,
        // say): end_session cleaned up before the windows and the history
        // entry above came to be, so once more for those.
        if active.over.load(Ordering::SeqCst) && self.active.lock().unwrap().is_none() {
            tracing::info!("the session ended while it was being opened");
            self.note(active, |e| e.finish("peer disconnected"));
            drop(self.close_session(active));
            crate::tray::set_connected(&self.app, None);
            self.emit("session-ended", "peer disconnected".to_string());
        }
        info
    }

    // ----- swapping sides -----

    /// Host: ask the viewer to swap sides, so that we watch it instead. The
    /// person there decides, and chooses what we may do.
    pub async fn request_reverse(&self) -> Result<()> {
        let a = self.active()?;
        anyhow::ensure!(a.role == Role::Host && a.can_reverse, "cannot swap sides");
        if a.reverse_asked.swap(true, Ordering::Relaxed) {
            return Ok(()); // still waiting for the answer
        }
        let sent = a.session.send(&ControlMessage::ReverseRequest).await;
        if sent.is_err() {
            a.reverse_asked.store(false, Ordering::Relaxed);
        }
        sent
    }

    /// Viewer: answer the host's wish to swap sides. `Some`: what it may do
    /// on this computer.
    pub async fn answer_reverse(self: &Arc<Self>, grant: Option<Permissions>) -> Result<()> {
        let a = self.active()?;
        // Only an open question can be answered, and once.
        anyhow::ensure!(
            a.role == Role::Viewer && a.reverse_asked.swap(false, Ordering::Relaxed),
            "request expired"
        );
        let grant = grant.map(|p| Permissions { view: true, ..p });
        if grant.is_none() {
            a.swap_refused();
        }
        if let Some(granted) = grant {
            // First here: what the peer sends as a viewer must find a host.
            self.swap_sides(&a, granted).await?;
        }
        a.session
            .send(&ControlMessage::ReverseAnswer(grant))
            .await?;
        if grant.is_some()
            && let Ok(new) = self.active()
        {
            // Only now: the peer is a viewer once it has the answer, and
            // takes this from nobody else.
            self.send_protection(&new).await;
            self.sync_wake();
        }
        Ok(())
    }

    /// A request to swap sides the person never answered is a "no" after a
    /// while: the other side stops waiting, and the question closes here.
    fn spawn_reverse_wait(self: &Arc<Self>, a: &Arc<Active>, seq: u64) {
        let (me, a) = (self.clone(), a.clone());
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(REVERSE_WAIT).await;
            // Answered meanwhile, or a later request is open by now.
            if a.reverse_seq.load(Ordering::Relaxed) != seq
                || !me.is_current(&a)
                || !a.reverse_asked.swap(false, Ordering::Relaxed)
            {
                return;
            }
            a.swap_refused();
            me.emit("reverse-expired", ());
            let _ = a.session.send(&ControlMessage::ReverseAnswer(None)).await;
        });
    }

    /// The same session goes on with the roles swapped; `granted` is what the
    /// new viewer may do. The chat stays, running transfers stop.
    async fn swap_sides(self: &Arc<Self>, old: &Arc<Active>, granted: Permissions) -> Result<()> {
        self.cancel_forbidden_files(old, Permissions::VIEW_ONLY)
            .await;
        let role = match old.role {
            Role::Host => Role::Viewer,
            Role::Viewer => Role::Host,
        };
        let limited = self.settings.lock().unwrap().only_monitor().is_some();
        let mut new = Active::new(
            old.session.clone(),
            role,
            old.node.clone(),
            old.downloads.clone(),
            Permissions::FULL,
            true,
            limited,
        );
        new.knows_cursor = AtomicBool::new(old.knows_cursor.load(Ordering::Relaxed));
        new.view.get_mut().unwrap().swapped = true;
        new.files_clip = AtomicBool::new(old.files_clip.load(Ordering::Relaxed));
        new.folders_clip = AtomicBool::new(old.folders_clip.load(Ordering::Relaxed));
        new.knows_recording = AtomicBool::new(old.knows_recording.load(Ordering::Relaxed));
        new.chat = Mutex::new(std::mem::take(&mut *old.chat.lock().unwrap()));
        new.clipboard = Mutex::new(std::mem::take(&mut *old.clipboard.lock().unwrap()));
        let new = Arc::new(new);
        {
            let mut slot = self.active.lock().unwrap();
            if !slot.as_ref().is_some_and(|a| Arc::ptr_eq(a, old)) {
                bail!("not connected"); // ended meanwhile
            }
            // In this order: see `Active::granted`.
            old.over.store(true, Ordering::SeqCst);
            old.session.set_granted(granted);
            *slot = Some(new.clone());
        }
        tracing::info!("sides swapped, now {role:?}");
        self.note(old, |e| e.finish("reversed"));
        drop(self.close_session(old));
        self.emit("session-reversed", ());
        if role == Role::Host {
            // Frames still on their way to the viewer we were: read and
            // dropped, or they would come first if the sides swap back.
            let session = new.session.clone();
            let drain = tauri::async_runtime::spawn(async move {
                let mut rx = VideoReceiver::new(session);
                while let Ok(Some(_)) = rx.next().await {}
            });
            new.view_tasks.lock().unwrap().push(drain);
        }
        self.open_session(&new, false);
        Ok(())
    }

    async fn end_session(&self, active: &Arc<Active>, reason: &str) {
        {
            let mut slot = self.active.lock().unwrap();
            if !slot.as_ref().is_some_and(|a| Arc::ptr_eq(a, active)) {
                return; // already ended
            }
            active.over.store(true, Ordering::SeqCst);
            *slot = None;
        }
        tracing::info!("session ended: {reason}");
        self.note(active, |e| e.finish(reason));
        let wallpaper = self.close_session(active);
        crate::tray::set_connected(&self.app, None);
        self.emit("session-ended", reason.to_string());
        // So that a disconnect returns with the picture back, mostly; quitting
        // waits for it again (tray::quit).
        if let Some(back) = wallpaper {
            let _ = tokio::time::timeout(Duration::from_millis(1500), back).await;
        }
        // Network settings changed meanwhile: restart from a task of its own,
        // not from the one that ran this session.
        let core = self.app.state::<Arc<Core>>().inner().clone();
        tauri::async_runtime::spawn(core.restart_if_due());
    }

    /// Undo [`Self::open_session`] for a session no longer in the slot.
    /// Returns the wait for the desktop picture, if it was hidden.
    fn close_session(&self, active: &Active) -> Option<impl Future + Send + use<>> {
        #[cfg(windows)]
        active.awake.lock().unwrap().take();
        self.clip_stop(active, true);
        self.image_stop(active);
        // Asked first, so the picture comes back while the rest closes.
        let wallpaper =
            std::mem::take(&mut *active.wallpaper.lock().unwrap()).then(crate::wallpaper::restore);
        active.shutdown();
        self.end_recording(active, None);
        if active.role == Role::Host {
            for label in [BAR_WINDOW, POINTER_WINDOW] {
                if let Some(w) = self.app.get_webview_window(label) {
                    let _ = w.destroy();
                }
            }
            self.hide_from_capture(false);
            // Back to where the person was before the connection, unless
            // PeerDesk was waiting in the tray (nobody at the computer).
            if self
                .app
                .get_webview_window("main")
                .is_some_and(|w| w.is_visible().unwrap_or(true))
            {
                self.show_main();
            }
        } else if let Some(view) = self.app.get_webview_window(VIEW_WINDOW) {
            // Back to the main window, unless the person was in another
            // program or PeerDesk waits in the tray.
            let used = view.is_focused().unwrap_or(false);
            let _ = view.destroy();
            if used
                && self
                    .app
                    .get_webview_window("main")
                    .is_some_and(|w| w.is_visible().unwrap_or(true))
            {
                self.show_main();
            }
        }
        wallpaper
    }

    /// Viewer: the other side's screen and its toolbar, in a window of their
    /// own. The main window stays as it is, behind it.
    fn open_view(&self, active: &Active, peer: &str) {
        let built = WebviewWindowBuilder::new(
            &self.app,
            VIEW_WINDOW,
            WebviewUrl::App("screen.html".into()),
        )
        .title(format!("{peer} - PeerDesk"))
        .inner_size(1200.0, 800.0)
        .min_inner_size(720.0, 520.0)
        .center()
        .decorations(false)
        .shadow(true)
        .theme(Some(tauri::Theme::Dark))
        .background_color(tauri::window::Color(11, 12, 18, 255))
        .visible(false)
        .build();
        let view = match built {
            Ok(w) => w,
            Err(e) => {
                // Watching without a window makes no sense: leave.
                tracing::warn!("viewer window: {e}");
                active.session.close();
                return;
            }
        };
        if let Err(e) = self.place_view(&view) {
            tracing::warn!("placing the viewer window: {e}");
        }
        // The other side's screen is not for other programs' screenshots and
        // recordings: they get a black window, until that side says otherwise.
        set_capture(&view, Capture::Black);
        #[cfg(windows)]
        if let Ok(hwnd) = view.hwnd() {
            active.view_window.store(hwnd.0 as isize, Ordering::Relaxed);
        }
        let _ = view.show();
        let _ = view.set_focus();
    }

    /// As large as the main window and a little off it, so that both show;
    /// maximized if that one is.
    fn place_view(&self, view: &WebviewWindow) -> tauri::Result<()> {
        let Some(main) = self.app.get_webview_window("main") else {
            return Ok(());
        };
        if !main.is_visible()? || main.is_minimized()? {
            return Ok(());
        }
        let Some(m) = main.current_monitor()? else {
            return Ok(());
        };
        let maximized = main.is_maximized()?;
        let area = m.work_area();
        let (pos, size) = (main.outer_position()?, main.inner_size()?);
        if maximized {
            // Onto the same monitor first.
            view.set_position(area.position)?;
            return view.maximize();
        }
        let step = (32.0 * m.scale_factor()) as i32;
        let fits =
            |at: i32, len: u32, from: i32, room: u32| at + step + len as i32 <= from + room as i32;
        let x = if fits(pos.x, size.width, area.position.x, area.size.width) {
            pos.x + step
        } else {
            pos.x - step
        };
        let y = if fits(pos.y, size.height, area.position.y, area.size.height) {
            pos.y + step
        } else {
            pos.y - step
        };
        let at = tauri::PhysicalPosition::new(x.max(area.position.x), y.max(area.position.y));
        // The monitor first: its scale changes the size.
        view.set_position(at)?;
        view.set_size(size)?;
        view.set_position(at)
    }

    /// Viewer: bring the other side's screen to the front. `after_question`:
    /// only if a question from there had taken the person away from it.
    pub fn show_view(&self, after_question: bool) {
        let Ok(a) = self.active() else { return };
        if after_question && !a.left_view.swap(false, Ordering::Relaxed) {
            return;
        }
        if let Some(w) = self.app.get_webview_window(VIEW_WINDOW) {
            let _ = w.unminimize();
            let _ = w.set_focus();
        }
    }

    /// The other side asks something: that happens in the main window.
    fn show_question(&self, a: &Active) {
        let viewing = self
            .app
            .get_webview_window(VIEW_WINDOW)
            .is_some_and(|w| w.is_focused().unwrap_or(false));
        if viewing {
            a.left_view.store(true, Ordering::Relaxed);
        }
        self.show_main();
    }

    /// Viewer: for the viewer window, when it has loaded.
    pub fn view_state(&self) -> ViewState {
        self.active()
            .map(|a| a.view.lock().unwrap().clone())
            .unwrap_or_default()
    }

    /// A network setting was saved while a session runs: restart when it ends.
    pub fn defer_restart(&self) {
        self.restart_due.store(true, Ordering::Relaxed);
    }

    /// The session is over: apply network settings saved during it. A restart
    /// would break a connection request that waits for an answer, or an
    /// attempt of our own, so those are waited out first.
    async fn restart_if_due(self: Arc<Self>) {
        while self.restart_due.load(Ordering::Relaxed) {
            if self.active.lock().unwrap().is_some() {
                // Another session began; its end brings us back here.
                return;
            }
            if !self.busy() {
                tracing::info!("restarting the network with the settings saved during the session");
                if let Err(e) = self.start_node().await {
                    // Reported to the UI by start_node (`node-error`).
                    tracing::warn!("restart after session failed: {e:#}");
                }
                return;
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    }

    /// The wallpaper switch changed: apply it to a session sharing this screen.
    pub fn set_hide_wallpaper(&self, on: bool) {
        let Ok(a) = self.active() else { return };
        if a.role != Role::Host || !a.granted().view {
            return;
        }
        let mut hidden = a.wallpaper.lock().unwrap();
        // Ended meanwhile: end_session puts it back (or did already).
        if !self.is_current(&a) || *hidden == on {
            return;
        }
        *hidden = on;
        if on {
            crate::wallpaper::hide();
        } else {
            drop(crate::wallpaper::restore());
        }
    }

    /// Change what the viewer may do in `a`'s session, unless `a` is over.
    /// In one step with the check: after a swap the session carries the
    /// permissions of the other direction, which only the person here sets.
    fn set_granted(&self, a: &Arc<Active>, granted: Permissions) -> bool {
        let slot = self.active.lock().unwrap();
        let current = slot.as_ref().is_some_and(|x| Arc::ptr_eq(x, a));
        if current {
            a.session.set_granted(granted);
        }
        current
    }

    /// `a` is still the session in the slot (end_session clears it first).
    fn is_current(&self, a: &Arc<Active>) -> bool {
        self.active
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|x| Arc::ptr_eq(x, a))
    }

    /// Keep PeerDesk's own window out of every screen capture, including the
    /// one we stream: the viewer then sees what is behind it. Remote clicks on
    /// it are dropped separately by the input injector. A viewer with full
    /// access sees every window but the pointer drawn for it.
    fn hide_from_capture(&self, hide: bool) {
        let full = self.gives_full_access();
        for (label, w) in self.app.webview_windows() {
            exclude_from_capture(&w, hide && (!full || label == POINTER_WINDOW));
        }
    }

    /// Someone with full access is connected to us now.
    fn gives_full_access(&self) -> bool {
        self.active()
            .is_ok_and(|a| a.role == Role::Host && a.full_access.load(Ordering::Relaxed))
    }

    /// Someone is connected to us now.
    pub fn is_host(&self) -> bool {
        self.active().is_ok_and(|a| a.role == Role::Host)
    }

    /// The settings changed: whoever is connected and may no longer have full
    /// access loses it at once. Nobody gains it while connected.
    pub fn check_full_access(&self) {
        let Ok(a) = self.active() else { return };
        if a.role != Role::Host {
            return;
        }
        let peer = a.session.peer().to_string();
        if self.settings.lock().unwrap().full_access_for(&peer)
            || !a.full_access.swap(false, Ordering::Relaxed)
        {
            return;
        }
        tracing::info!("full access taken back");
        a.stop_admin_helper();
        self.hide_from_capture(true);
    }

    /// Host: administrators' windows take the viewer's input too, once the
    /// helper is up (a second or so). Without it everything else still works.
    fn start_admin_helper(&self, active: &Arc<Active>) {
        #[cfg(windows)]
        {
            if peerdesk_input::runs_as_admin() || !crate::admin::installed() {
                return;
            }
            let active = active.clone();
            tauri::async_runtime::spawn(async move {
                match crate::admin::connect().await {
                    Ok(pipe) => {
                        let done = active.helper_done.lock().unwrap();
                        if !*done {
                            peerdesk_input::set_relay(Some(crate::admin::serve(pipe)));
                            tracing::info!("administrator helper connected");
                        }
                    }
                    Err(e) => tracing::warn!("administrator helper: {e:#}"),
                }
            });
        }
        #[cfg(not(windows))]
        let _ = active;
    }

    /// Viewer: make the window with the other side's screen black in every
    /// capture of this screen, or visible again. PeerDesk's own screenshots
    /// do not come from the screen.
    fn blacken_view(&self, on: bool) {
        if let Some(w) = self.app.get_webview_window(VIEW_WINDOW) {
            set_capture(&w, if on { Capture::Black } else { Capture::Normal });
        }
    }

    /// Host: tell the viewer whether its window is to stay black for other
    /// programs (our setting). Its window is black until it hears otherwise.
    pub async fn send_protection(&self, a: &Active) {
        // Not to an older version: it has no use for it.
        if a.role != Role::Host || !a.knows_recording.load(Ordering::Relaxed) {
            return;
        }
        let on = self.settings.lock().unwrap().protect_view;
        if let Err(e) = a.session.send(&ControlMessage::ProtectView(on)).await {
            tracing::debug!("view protection: {e:#}");
        }
    }

    /// Host: tell the connected viewer how to switch this computer on, or
    /// that it no longer may. To be called whenever that may have changed.
    pub fn sync_wake(self: &Arc<Self>) {
        let me = self.clone();
        tauri::async_runtime::spawn(async move {
            let Ok(a) = me.active() else { return };
            // Not to an older version: it would end the connection over it.
            if a.role != Role::Host || !a.files_clip.load(Ordering::Relaxed) {
                return;
            }
            let cards = tauri::async_runtime::spawn_blocking(wake::own_macs)
                .await
                .unwrap_or_default();
            let _one = me.wake_sending.lock().await;
            let may = !me.is_incognito()
                && me
                    .settings
                    .lock()
                    .unwrap()
                    .wakeable_by(&a.session.peer().to_string());
            let macs = if may { cards } else { Vec::new() };
            if let Err(e) = a.session.send(&ControlMessage::WakeInfo { macs }).await {
                tracing::debug!("wake-up info: {e:#}");
            }
        });
    }

    /// This computer came back from sleep. When a device may have woken it,
    /// it stays awake for a while: Windows would send it back to sleep within
    /// about two minutes, often before anybody has connected.
    #[cfg(windows)]
    pub fn resumed(self: &Arc<Self>, how: Resumed) {
        let wake = self.wakes.fetch_add(1, Ordering::SeqCst) + 1;
        if how == Resumed::Person || !self.settings.lock().unwrap().wakeable() {
            // Somebody is there: the usual power settings are right.
            self.awake.lock().unwrap().take();
            return;
        }
        tracing::info!("woke up: staying awake for a while");
        *self.awake.lock().unwrap() = Awake::hold();
        let me = self.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(STAY_AWAKE).await;
            let mut awake = me.awake.lock().unwrap();
            if me.wakes.load(Ordering::SeqCst) == wake {
                awake.take();
            }
        });
    }

    /// Viewer: how to switch the connected computer on, or no longer.
    fn on_wake_info(&self, a: &Active, macs: &[wake::Mac]) {
        // Nothing is kept of what happens while incognito.
        if self.is_incognito() {
            return;
        }
        let changed = self
            .wake
            .lock()
            .unwrap()
            .set_macs(&a.session.peer().to_string(), macs);
        match changed {
            Ok(true) => self.emit("wakeable", self.wakeable()),
            Ok(false) => {}
            Err(e) => tracing::warn!("wake-up list: {e:#}"),
        }
    }

    /// IDs of the computers we may switch on.
    pub fn wakeable(&self) -> Vec<String> {
        self.wake.lock().unwrap().ids()
    }

    pub fn wake_address(&self, id: &str) -> String {
        let target = self.wake.lock().unwrap().get(id);
        target.map(|t| t.address).unwrap_or_default()
    }

    pub fn set_wake_address(&self, id: &str, address: &str) -> Result<()> {
        self.wake.lock().unwrap().set_address(id, address)
    }

    pub fn forget_wake(&self, id: &str) {
        match self.wake.lock().unwrap().forget(id) {
            Ok(false) => return,
            Ok(true) => {}
            Err(e) => tracing::warn!("wake-up list: {e:#}"),
        }
        self.emit("wakeable", self.wakeable());
    }

    /// Send the wake-up signal to a computer that allowed it.
    pub async fn wake(&self, id: &str) -> Result<()> {
        let target = self.wake.lock().unwrap().get(id);
        wake::wake(&target.context("unknown device")?).await
    }

    /// The small always-on-top bar: who is connected, live permission
    /// switches, disconnect. The main window keeps its state, minimized.
    fn open_bar(&self) {
        // Out of the way; a window waiting in the tray stays hidden
        // (minimizing would show it on the taskbar).
        if let Some(main) = self.app.get_webview_window("main")
            && main.is_visible().unwrap_or(true)
        {
            let _ = main.minimize();
        }
        if self.app.get_webview_window(BAR_WINDOW).is_some() {
            return;
        }
        let (w, h) = BAR_SIZE;
        let mut b =
            WebviewWindowBuilder::new(&self.app, BAR_WINDOW, WebviewUrl::App("bar.html".into()))
                .title(bar_title())
                .inner_size(w, h)
                .resizable(false)
                .decorations(false)
                .transparent(true)
                .shadow(false)
                // Until unpinned on the bar (bar.ts).
                .always_on_top(true)
                // Its own taskbar button: minimized there, back with a click.
                .skip_taskbar(false)
                .focused(false);
        if let Ok(Some(m)) = self.app.primary_monitor() {
            let sf = m.scale_factor();
            let x = f64::from(m.position().x) / sf + (f64::from(m.size().width) / sf - w) / 2.0;
            let y = f64::from(m.position().y) / sf + 10.0;
            b = b.position(x, y);
        }
        match b.build() {
            Ok(win) => exclude_from_capture(&win, !self.gives_full_access()),
            Err(e) => tracing::warn!("host bar: {e}"),
        }
    }

    /// Host: the viewer looks at another monitor now; the bar goes there too,
    /// to the same place on it, so the person here sees which one it is.
    #[cfg(windows)]
    fn move_bar(&self, monitor: usize) {
        let Some(bar) = self.app.get_webview_window(BAR_WINDOW) else {
            return;
        };
        let (Ok(rect), Ok(list)) = (
            peerdesk_input::monitor_rect(monitor),
            bar.available_monitors(),
        ) else {
            return;
        };
        let Some(to) = list
            .iter()
            .find(|m| (m.position().x, m.position().y) == (rect.x, rect.y))
        else {
            return;
        };
        if bar.is_minimized().unwrap_or(false) {
            show_without_focus(&bar);
        }
        let place = |m: &tauri::Monitor| {
            let area = m.work_area();
            (
                (f64::from(area.position.x), f64::from(area.position.y)),
                (f64::from(area.size.width), f64::from(area.size.height)),
                m.scale_factor(),
            )
        };
        let (Ok(pos), Ok(size)) = (bar.outer_position(), bar.outer_size()) else {
            return;
        };
        let (to_pos, to_size, to_scale) = place(to);
        // Middle of the bar as a share of the width, and how far below the top.
        let (mut across, mut below, mut scale) = (0.5, 10.0, to_scale);
        if let Ok(Some(from)) = bar.current_monitor() {
            let (from_pos, from_size, from_scale) = place(&from);
            across = (f64::from(pos.x) + f64::from(size.width) / 2.0 - from_pos.0) / from_size.0;
            below = (f64::from(pos.y) - from_pos.1) / from_scale;
            scale = from_scale;
        }
        let w = f64::from(size.width) / scale * to_scale;
        let h = f64::from(size.height) / scale * to_scale;
        let x = (across * to_size.0 - w / 2.0).clamp(0.0, (to_size.0 - w).max(0.0));
        let y = (below * to_scale).clamp(0.0, (to_size.1 - h).max(0.0));
        let at = tauri::PhysicalPosition::new(
            (to_pos.0 + x).round() as i32,
            (to_pos.1 + y).round() as i32,
        );
        // Twice: arriving at a monitor with another scale resizes the window,
        // which can shift it.
        for _ in 0..2 {
            if let Err(e) = bar.set_position(at) {
                tracing::warn!("moving the bar: {e}");
            }
        }
    }

    /// Draw (or hide) the viewer's pointer on our screen. Only while the viewer
    /// does not move the real cursor: no control, or the person here has the
    /// mouse for now.
    fn show_pointer(&self, a: &Active, x: f32, y: f32, visible: bool) {
        let visible = visible && (!a.granted().control || local_priority());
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
    /// tell the viewer so it knows why nothing happens. Also keeps the bar on
    /// the monitor being watched.
    fn spawn_host_watch(self: &Arc<Self>, active: &Arc<Active>) {
        #[cfg(windows)]
        {
            match peerdesk_input::LocalInputWatch::start() {
                Ok(w) => *active.local_input.lock().unwrap() = Some(w),
                Err(e) => tracing::warn!("{e:#}"),
            }
            let me = self.clone();
            let active = active.clone();
            tauri::async_runtime::spawn(async move {
                let mut busy = false;
                let mut watched = monitor_place(active.monitor.load(Ordering::Relaxed) as usize);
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
                    let monitor = active.monitor.load(Ordering::Relaxed) as usize;
                    let place = monitor_place(monitor);
                    if place != watched && place.is_some() {
                        if place.map(|p| p.number) != watched.map(|p| p.number) {
                            me.move_bar(monitor);
                        }
                        watched = place;
                        me.emit("host-monitor", place);
                    }
                    let now = active.granted().control && peerdesk_input::local_input_active();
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
                            && let Err(e) = h.set_cursor(busy || !active.granted().control)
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

    /// Host: tell the viewer what the mouse pointer looks like while it moves
    /// it: the pointer is not in the picture then, the viewer sees its own.
    fn spawn_cursor_watch(self: &Arc<Self>, active: &Arc<Active>) {
        #[cfg(windows)]
        {
            if !active.knows_cursor.load(Ordering::Relaxed) {
                return;
            }
            let me = self.clone();
            let active = active.clone();
            tauri::async_runtime::spawn(async move {
                let mut sent = None;
                let mut blocked = BlockWatch::default();
                loop {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    if !me.is_current(&active) {
                        break;
                    }
                    // Right after swapping sides the peer is not a viewer yet.
                    if active.screen.lock().unwrap().is_none() {
                        continue;
                    }
                    let control = active.granted().control;
                    let full = active.full_access.load(Ordering::Relaxed);
                    if let Some(by) = blocked.changed(|| {
                        control
                            .then(|| peerdesk_input::input_blocked(full))
                            .flatten()
                    }) {
                        let _ = active.session.send(&ControlMessage::InputBlocked(by)).await;
                    }
                    // Once in any case: it tells the viewer that this side
                    // knows the message, should they swap.
                    let now = if active.granted().control {
                        peerdesk_input::cursor_shape()
                    } else if sent.is_none() {
                        Default::default()
                    } else {
                        continue;
                    };
                    if sent != Some(now)
                        && active
                            .session
                            .send(&ControlMessage::Cursor(now))
                            .await
                            .is_ok()
                    {
                        sent = Some(now);
                    }
                }
            });
        }
        #[cfg(not(windows))]
        let _ = (self, active);
    }

    /// Host: start sharing the screen the way the viewer asked for, but never
    /// another monitor than the one chosen in Settings.
    async fn start_screen(&self, a: &Active, req: ScreenRequest) -> Result<()> {
        let s = &a.session;
        *a.request.lock().unwrap() = Some(req);
        a.screen.lock().unwrap().take();
        #[cfg(windows)]
        a.input.lock().unwrap().take();
        let only = || self.settings.lock().unwrap().only_monitor();
        let res = if a.granted().view {
            ScreenHost::start(
                s.clone(),
                req,
                !a.granted().control,
                a.monitor.clone(),
                only(),
            )
            .map_err(|e| {
                tracing::warn!("screen sharing did not start: {e:#}");
                stop_reason::START_FAILED
            })
        } else {
            Err(stop_reason::NOT_PERMITTED)
        };
        match res {
            Ok(h) => {
                let mut screen = a.screen.lock().unwrap();
                // Chosen anew while it started.
                screen.insert(h).limit(only());
                drop(screen);
                self.emit("host-watching", true);
            }
            Err(reason) => {
                s.send(&ControlMessage::ScreenStopped {
                    reason: reason.into(),
                })
                .await?
            }
        }
        Ok(())
    }

    /// The monitor others may see was chosen anew: apply it to a session
    /// sharing this screen.
    pub async fn apply_share_monitor(&self) -> Result<()> {
        let Ok(a) = self.active() else { return Ok(()) };
        if a.role != Role::Host {
            return Ok(());
        }
        let only = self.settings.lock().unwrap().only_monitor();
        {
            let screen = a.screen.lock().unwrap();
            if let Some(h) = screen.as_ref().filter(|h| h.is_running()) {
                h.limit(only);
                return Ok(());
            }
            if only.is_some() {
                a.monitor.store(NO_MONITOR, Ordering::Relaxed);
            }
        }
        // Sharing had failed: this may be the way out.
        let req = *a.request.lock().unwrap();
        match req {
            Some(req) => self.start_screen(&a, req).await,
            None => Ok(()),
        }
    }

    /// For the host bar, which opens after the session started.
    pub fn session_info(&self) -> Option<SessionInfo> {
        let a = self.active.lock().unwrap().clone()?;
        Some(a.info())
    }

    /// Something a restart would break: a session, or a connection request
    /// waiting for an answer on either side.
    pub fn busy(&self) -> bool {
        self.active.lock().unwrap().is_some()
            || !self.pending.lock().unwrap().is_empty()
            || self.cancel_connect.lock().unwrap().is_some()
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
        // Act only on what the peer's role may send: a host must never start
        // our screen share or drive our mouse and keyboard, and a viewer must
        // never change its own permissions. An honest peer never trips this.
        let allowed = match a.role {
            Role::Host => msg.sent_by().viewer_may_send(),
            Role::Viewer => msg.sent_by().host_may_send(),
        };
        if !allowed {
            let what: String = format!("{msg:?}").chars().take(60).collect();
            tracing::warn!("ignored a message the peer may not send: {what}");
            return Ok(());
        }
        let s = &a.session;
        match msg {
            ControlMessage::Ping { nonce } => s.send(&ControlMessage::Pong { nonce }).await?,
            // Host side.
            ControlMessage::StartScreen(req) => self.start_screen(a, req).await?,
            ControlMessage::StopScreen => {
                a.request.lock().unwrap().take();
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
                            PathKind::Local => "local",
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
                if a.granted().clipboard {
                    self.text_arrived(a, text);
                }
            }
            ControlMessage::FileOffer(offer) => {
                // Checked and stored under one lock so two offers cannot both
                // take the last place.
                let refused = if a.granted().file_transfer {
                    let mut waiting = a.incoming.lock().unwrap();
                    let mut verdict =
                        check_offer(&offer, waiting.len(), waiting.contains_key(&offer.id));
                    // Nobody is asked, so nobody would notice a disk filling up.
                    // The files come in next to our own data and are then moved
                    // to the downloads: there must be room on both disks.
                    if verdict.is_ok() && a.unattended && a.role == Role::Host {
                        let coming = waiting
                            .values()
                            .fold(offer.total_bytes, |n, o| n.saturating_add(o.total_bytes));
                        let full = [&a.downloads, &identity::default_data_dir()]
                            .into_iter()
                            .filter_map(|p| free_space(p))
                            .any(|free| !leaves_room(coming, free));
                        if full {
                            verdict = Err("the disk would be nearly full");
                        }
                    }
                    if verdict.is_ok() {
                        waiting.insert(offer.id, offer.clone());
                    }
                    verdict.err()
                } else {
                    Some("file transfer is not allowed")
                };
                if let Some(why) = refused {
                    tracing::warn!("turned down file offer {}: {why}", offer.id);
                    s.send(&ControlMessage::FileCancel { id: offer.id }).await?;
                } else {
                    tracing::info!(
                        "offered {} file(s), {} bytes",
                        offer.files.len(),
                        offer.total_bytes
                    );
                    self.note(a, |e| {
                        let mut f = Files::new(Dir::In, offer.id, &offer.files, offer.total_bytes);
                        f.folder = a.downloads.display().to_string();
                        e.push(What::Files(f));
                    });
                    if a.unattended && a.role == Role::Host {
                        // Nobody is here to press Accept, and the window is
                        // out of reach of remote input. The offer passed the
                        // same checks; it goes the way an accepted one does,
                        // and the window only shows it as accepted.
                        let mut event = serde_json::to_value(&offer)?;
                        event["auto"] = true.into();
                        self.emit("file-offer", event);
                        self.accept_files(a.clone(), offer, None).await?;
                    } else {
                        // The question is asked in the main window.
                        self.show_question(a);
                        self.emit("file-offer", offer);
                    }
                }
            }
            ControlMessage::FileAccept { id } => {
                // The peer took up an offer made for a paste of ours.
                let live = a.outgoing.lock().unwrap().contains_key(&id);
                if live
                    && let Some(o) = a.clip.lock().unwrap().ours.as_mut()
                    && o.offer.as_ref().is_some_and(|f| f.id == id)
                {
                    o.accepted = true;
                }
                self.note_files(a, Dir::Out, id, FileState::Accepted);
                self.emit("file-accepted", id);
            }
            ControlMessage::FileCancel { id } => {
                // The peer cancelled (or declined): stop our side of it.
                if let Some(root) = a.outgoing.lock().unwrap().remove(&id) {
                    a.node.transfer().revoke(root);
                    self.note(a, |e| {
                        if let Some(f) = e.files_mut(Dir::Out, id) {
                            f.set(if f.state == FileState::Offered {
                                FileState::Declined
                            } else {
                                FileState::Cancelled
                            });
                        }
                    });
                    self.emit_cancelled(id, "out");
                }
                if let Some(stop) = a.downloading.lock().unwrap().remove(&id) {
                    // The download task reports it.
                    let _ = stop.send(());
                } else if a.incoming.lock().unwrap().remove(&id).is_some() {
                    self.note_files(a, Dir::In, id, FileState::Cancelled);
                    self.emit_cancelled(id, "in");
                }
            }
            ControlMessage::FileDone { id } => {
                let live = a.outgoing.lock().unwrap().remove(&id);
                if let Some(root) = live {
                    a.node.transfer().revoke(root);
                    // The peer has all of what we announced (it accepted it
                    // first): a cut may now go to the Recycle Bin.
                    if let Some(o) = a.clip.lock().unwrap().ours.as_mut()
                        && o.accepted
                        && o.offer.as_ref().is_some_and(|f| f.id == id)
                    {
                        o.delivered = true;
                    }
                }
                self.note_files(a, Dir::Out, id, FileState::Done);
                self.emit("file-delivered", id);
            }
            ControlMessage::ClipboardImage {
                seq,
                width,
                height,
                len,
            } => self.image_announced(a, seq, width, height, len),
            ControlMessage::ClipboardFiles { seq, cut, files } => {
                // The first one says that the peer knows these messages; an
                // empty one is only that (see `knows_file_clipboard`).
                let first = !a.files_clip.swap(true, Ordering::Relaxed);
                if first && files.is_empty() {
                    a.folders_clip.store(cut, Ordering::Relaxed);
                } else {
                    self.clip_announced(a, seq, cut, files).await;
                }
            }
            ControlMessage::ClipboardFetch { seq } => self.clip_serve(a, seq).await?,
            ControlMessage::ClipboardOffer { seq, offer } => {
                self.clip_offer_arrived(a, seq, offer).await
            }
            ControlMessage::ClipboardPasted { seq } => self.clip_peer_pasted(a, seq).await,
            ControlMessage::Text(text) => self.on_chat(a, &text),
            ControlMessage::PermissionsChanged(p) if a.role == Role::Viewer => {
                // Not once the sides were swapped: a message from before would
                // set what the other side may do on this computer.
                if p == a.granted() || !self.set_granted(a, p) {
                    return Ok(());
                }
                tracing::info!("permissions now {p:?}");
                self.note(a, |e| e.push(What::Permissions { granted: p }));
                if !filesclip::allowed(p) {
                    self.clip_stop(a, false);
                }
                if !p.clipboard {
                    self.image_stop(a);
                }
                if !p.control {
                    #[cfg(windows)]
                    a.key_grab.lock().unwrap().take();
                }
                self.cancel_forbidden_files(a, p).await;
                self.emit("permissions", p);
            }
            ControlMessage::ViewerPointer { x, y, visible } if a.role == Role::Host => {
                self.show_pointer(a, x, y, visible);
            }
            ControlMessage::ReverseRequest if a.role == Role::Viewer => {
                if a.reverse_asked.load(Ordering::Relaxed) {
                    // The person is looking at this question already.
                } else if !a.may_ask_to_swap() {
                    // Asked again and again: no, without another window.
                    s.send(&ControlMessage::ReverseAnswer(None)).await?;
                } else if !a.reverse_asked.swap(true, Ordering::Relaxed) {
                    let seq = a.reverse_seq.fetch_add(1, Ordering::Relaxed) + 1;
                    self.show_question(a);
                    self.emit("reverse-request", ());
                    self.spawn_reverse_wait(a, seq);
                }
            }
            // Only an answer to our own question counts.
            ControlMessage::ReverseAnswer(answer)
                if a.role == Role::Host && a.reverse_asked.swap(false, Ordering::Relaxed) =>
            {
                match answer {
                    Some(granted) => self.swap_sides(a, granted).await?,
                    None => self.emit("reverse-declined", ()),
                }
            }
            ControlMessage::WakeInfo { macs } => self.on_wake_info(a, &macs),
            ControlMessage::RecordingRequest { id } => self.recording_asked(a, id).await?,
            ControlMessage::RecordingStopped { id } => self.recording_over(a, id),
            ControlMessage::RecordingAnswer { id, allowed } => {
                self.recording_answered(a, id, allowed).await?;
            }
            ControlMessage::ScreenshotRequest { id } => self.screenshot_asked(a, id).await?,
            ControlMessage::ScreenshotDropped { id } => {
                let was = a.peer_recording.lock().unwrap().shot.take_if(|s| *s == id);
                if was.is_some() {
                    self.emit("recording-asked", None::<u32>);
                }
            }
            ControlMessage::ProtectView(on) => {
                // The first one also says that the peer knows these messages
                // (see `knows_recording`).
                a.knows_recording.store(true, Ordering::Relaxed);
                tracing::info!("view protected from other captures: {on}");
                self.blacken_view(on);
                if !self.is_current(a) {
                    // Ended meanwhile, past its own clean-up.
                    self.blacken_view(false);
                }
            }
            ControlMessage::ScreenshotAnswer { id, allowed } => {
                self.screenshot_answered(a, id, allowed);
            }
            ControlMessage::HostBusy(busy) if a.role == Role::Viewer => {
                a.view.lock().unwrap().busy = busy;
                self.emit("host-busy", busy);
            }
            ControlMessage::InputBlocked(by) if a.role == Role::Viewer => {
                a.view.lock().unwrap().blocked = by;
                self.emit("input-blocked", by);
            }
            ControlMessage::Cursor(shape) if a.role == Role::Viewer => {
                a.knows_cursor.store(true, Ordering::Relaxed);
                a.view.lock().unwrap().cursor = Some(shape);
                self.emit("host-cursor", shape);
            }
            _ => {}
        }
        Ok(())
    }

    // ----- chat, both sides -----

    /// Send a chat message. Every window gets it through the `chat` event.
    pub async fn send_chat(&self, text: &str) -> Result<()> {
        let a = self.active()?;
        let text = clean_chat(text).context("empty message")?;
        a.session.send(&ControlMessage::Text(text.clone())).await?;
        let m = a.chat.lock().unwrap().sent(text);
        self.emit("chat", m);
        Ok(())
    }

    /// The chat so far, for a window that opens during the session.
    pub fn chat_log(&self) -> Vec<ChatMessage> {
        let Some(a) = self.active.lock().unwrap().clone() else {
            return Vec::new();
        };
        let chat = a.chat.lock().unwrap();
        chat.log.iter().cloned().collect()
    }

    fn on_chat(&self, a: &Active, text: &str) {
        let Some(m) = a.chat.lock().unwrap().received(text, Instant::now()) else {
            return;
        };
        match a.role {
            // The bar opens its chat on the event; it may be on the taskbar.
            Role::Host => {
                if let Some(bar) = self.app.get_webview_window(BAR_WINDOW) {
                    if bar.is_minimized().unwrap_or(false) {
                        show_without_focus(&bar);
                    }
                    // Unpinned, it may lie under other windows.
                    if !bar.is_always_on_top().unwrap_or(true) && !bar.is_focused().unwrap_or(true)
                    {
                        let _ = bar
                            .request_user_attention(Some(tauri::UserAttentionType::Informational));
                    }
                }
            }
            Role::Viewer => {
                if let Some(view) = self.app.get_webview_window(VIEW_WINDOW)
                    && !view.is_focused().unwrap_or(true)
                {
                    let _ =
                        view.request_user_attention(Some(tauri::UserAttentionType::Informational));
                }
            }
        }
        self.emit("chat", m);
    }

    /// Host: wait until the click or drag that is on the bar now has ended.
    pub async fn bar_mouse_up(&self) {
        #[cfg(windows)]
        while peerdesk_input::mouse_button_down() {
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    }

    /// Host: the bar was only clicked, nobody types in it: the keyboard goes
    /// back to the window before it, and with it the viewer's keys.
    pub fn bar_give_focus_back(&self) {
        #[cfg(windows)]
        if let Some(bar) = self.app.get_webview_window(BAR_WINDOW)
            && let Ok(hwnd) = bar.hwnd()
        {
            peerdesk_input::give_focus_back(hwnd.0 as isize);
        }
    }

    /// Host: grow the bar to show the chat under it, or shrink it back. A bar
    /// near the bottom of the screen moves up so the chat stays on it.
    pub fn set_bar_chat(&self, open: bool) -> Result<()> {
        let bar = self
            .app
            .get_webview_window(BAR_WINDOW)
            .context("no host bar")?;
        let (w, h) = (self.bar_width(), BAR_SIZE.1);
        let h = if open { h + BAR_CHAT_HEIGHT } else { h };
        bar.set_size(tauri::LogicalSize::new(w, h))?;
        if open
            && !bar.is_minimized().unwrap_or(false)
            && let (Ok(Some(m)), Ok(pos), Ok(sf)) = (
                bar.current_monitor(),
                bar.outer_position(),
                bar.scale_factor(),
            )
        {
            let area = m.work_area();
            let bottom = area.position.y + area.size.height as i32;
            let over = pos.y + (h * sf).round() as i32 - bottom;
            if over > 0 {
                let y = (pos.y - over).max(area.position.y);
                bar.set_position(tauri::PhysicalPosition::new(pos.x, y))?;
            }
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

        let active = a.clone();
        let video = tauri::async_runtime::spawn(async move {
            let mut rx = VideoReceiver::new(active.session.clone());
            while let Ok(Some(f)) = rx.next().await {
                let h = f.header;
                let behind = match &*active.recording.lock().unwrap() {
                    Recording::On(_, rec) => {
                        rec.video(&f.data, h.keyframe, (h.width, h.height), h.captured_unix_us)
                    }
                    _ => false,
                };
                if behind {
                    tracing::warn!("recording: the disk is behind, frames left out");
                    let _ = active.session.send(&ControlMessage::RequestKeyframe).await;
                }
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
            tasks.push(tauri::async_runtime::spawn(play_audio(a.clone())));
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
        let before = a.granted();
        p.view = before.view;
        anyhow::ensure!(self.set_granted(&a, p), "not connected");
        if p != before {
            tracing::info!("permissions now {p:?}");
            self.note(&a, |e| e.push(What::Permissions { granted: p }));
        }
        if !filesclip::allowed(p) {
            self.clip_stop(&a, false);
        }
        if !p.clipboard {
            self.image_stop(&a);
        }
        if let Some(h) = a.screen.lock().unwrap().as_mut()
            && let Err(e) = h.set_cursor(!p.control || local_priority())
        {
            tracing::warn!("switching the pointer in the stream: {e:#}");
        }
        // Switching files off stops what is running too, not just new ones.
        self.cancel_forbidden_files(&a, p).await;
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

    // ----- recording (recorder.rs) -----

    /// Viewer: ask to record. Nothing is recorded before the other side's yes.
    pub async fn start_recording(self: &Arc<Self>) -> Result<()> {
        let a = self.active()?;
        anyhow::ensure!(a.role == Role::Viewer, "not viewing");
        if !a.knows_recording.load(Ordering::Relaxed) {
            // An older version passes the question over: no answer would come.
            self.recording_off(&a, Some("too_old"));
            return Ok(());
        }
        let id = a.next_recording.fetch_add(1, Ordering::Relaxed);
        {
            let mut rec = a.recording.lock().unwrap();
            if !matches!(*rec, Recording::Off) {
                return Ok(());
            }
            *rec = Recording::Asking(id);
        }
        self.emit("recording", serde_json::json!({ "state": "asking" }));
        if let Err(e) = a
            .session
            .send(&ControlMessage::RecordingRequest { id })
            .await
        {
            self.take_request_back(&a, id, None);
            return Err(e);
        }
        let me = self.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(recorder::ANSWER_TIMEOUT).await;
            if me.take_request_back(&a, id, Some("no_answer")) {
                let _ = a
                    .session
                    .send(&ControlMessage::RecordingStopped { id })
                    .await;
            }
        });
        Ok(())
    }

    /// Viewer: stop waiting for the answer to request `id`, if we still do.
    fn take_request_back(&self, a: &Arc<Active>, id: u32, reason: Option<&str>) -> bool {
        {
            let mut rec = a.recording.lock().unwrap();
            if !matches!(*rec, Recording::Asking(i) if i == id) {
                return false;
            }
            *rec = Recording::Off;
        }
        self.recording_off(a, reason);
        true
    }

    /// Viewer: show that nothing is being recorded; not once a new session runs.
    fn recording_off(&self, a: &Arc<Active>, reason: Option<&str>) {
        if self.is_current(a) {
            self.emit(
                "recording",
                serde_json::json!({ "state": "off", "reason": reason }),
            );
        }
    }

    /// Viewer: the other side answered, or takes its yes back.
    async fn recording_answered(
        self: &Arc<Self>,
        a: &Arc<Active>,
        id: u32,
        allowed: bool,
    ) -> Result<()> {
        if !allowed {
            if !self.take_request_back(a, id, Some("refused"))
                && self.end_recording(a, Some(id)).is_some()
            {
                self.recording_off(a, Some("withdrawn"));
            }
            return Ok(());
        }
        let (dir, sound) = {
            let s = self.settings.lock().unwrap();
            (s.recordings(), s.audio && a.granted().audio)
        };
        let failed = {
            let mut rec = a.recording.lock().unwrap();
            if !matches!(*rec, Recording::Asking(i) if i == id) {
                return Ok(()); // taken back meanwhile; the other side was told
            }
            let (me, active) = (self.clone(), a.clone());
            match Recorder::start(dir, sound, move |files, e| {
                me.recording_saved(&active, id, &files, e);
            }) {
                Ok(r) => {
                    *rec = Recording::On(id, r);
                    None
                }
                Err(e) => {
                    *rec = Recording::Off;
                    Some(e)
                }
            }
        };
        if let Some(e) = failed {
            tracing::warn!("recording did not start: {e:#}");
            self.recording_off(a, None);
            self.emit(
                "recording-saved",
                serde_json::json!({ "files": 0, "error": format!("{e:#}") }),
            );
            return a
                .session
                .send(&ControlMessage::RecordingStopped { id })
                .await;
        }
        if !self.is_current(a) {
            // The session ended meanwhile, past its own check for a recording.
            self.end_recording(a, Some(id));
            return Ok(());
        }
        self.emit("recording", serde_json::json!({ "state": "on" }));
        // The file starts with a whole picture.
        a.session.send(&ControlMessage::RequestKeyframe).await
    }

    /// Viewer: close our recording (only number `id`, if given).
    fn end_recording(&self, a: &Active, id: Option<u32>) -> Option<u32> {
        let mut rec = a.recording.lock().unwrap();
        match std::mem::take(&mut *rec) {
            Recording::On(i, r) if id.is_none_or(|id| id == i) => {
                r.stop();
                Some(i)
            }
            other => {
                *rec = other;
                None
            }
        }
    }

    /// Viewer: the recording's files are closed (called on its own thread).
    fn recording_saved(
        &self,
        a: &Arc<Active>,
        id: u32,
        files: &[PathBuf],
        error: Option<anyhow::Error>,
    ) {
        match &error {
            Some(e) => tracing::warn!("recording: {e:#}"),
            None => tracing::info!("recording saved, {} file(s)", files.len()),
        }
        // Ended by itself (disk full, say): the other side's sign goes too.
        if self.end_recording(a, Some(id)).is_some() {
            self.recording_off(a, None);
            let a = a.clone();
            tauri::async_runtime::spawn(async move {
                let _ = a
                    .session
                    .send(&ControlMessage::RecordingStopped { id })
                    .await;
            });
        }
        self.emit(
            "recording-saved",
            serde_json::json!({
                "files": files.len(),
                "error": error.map(|e| format!("{e:#}")),
            }),
        );
    }

    /// Viewer: stop recording, or stop asking.
    pub async fn stop_recording(&self) -> Result<()> {
        let a = self.active()?;
        let asking = match *a.recording.lock().unwrap() {
            Recording::Asking(id) => Some(id),
            _ => None,
        };
        let id = match asking {
            Some(id) if self.take_request_back(&a, id, None) => Some(id),
            _ => {
                let id = self.end_recording(&a, None);
                if id.is_some() {
                    self.recording_off(&a, None);
                }
                id
            }
        };
        match id {
            Some(id) => {
                a.session
                    .send(&ControlMessage::RecordingStopped { id })
                    .await
            }
            None => Ok(()),
        }
    }

    /// Host: the viewer wants to record. In a session somebody here approved,
    /// that person decides; with unattended access the viewer may.
    async fn recording_asked(self: &Arc<Self>, a: &Arc<Active>, id: u32) -> Result<()> {
        let refuse = {
            let mut p = a.peer_recording.lock().unwrap();
            if p.state != PeerState::Off || p.busy() || !a.granted().view {
                true
            } else {
                p.state = if a.unattended {
                    PeerState::On(id)
                } else {
                    PeerState::Asked(id)
                };
                false
            }
        };
        if refuse {
            return a
                .session
                .send(&ControlMessage::RecordingAnswer { id, allowed: false })
                .await;
        }
        if a.unattended {
            tracing::info!("the viewer records (unattended access)");
            self.note(a, |e| e.push(What::Recording));
            self.show_recording(true);
            return a
                .session
                .send(&ControlMessage::RecordingAnswer { id, allowed: true })
                .await;
        }
        // The question is asked in the main window.
        self.show_main();
        self.emit(
            "recording-asked",
            serde_json::json!({ "id": id, "shot": false }),
        );
        let (me, a) = (self.clone(), a.clone());
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(recorder::ASK_TIMEOUT).await;
            if me.is_current(&a)
                && let Err(e) = me.decide_recording(&a, id, false).await
            {
                tracing::debug!("recording answer: {e:#}");
            }
        });
        Ok(())
    }

    /// Host: the person here answered request `id`.
    pub async fn answer_recording(&self, id: u32, allow: bool) -> Result<()> {
        let a = self.active()?;
        anyhow::ensure!(a.role == Role::Host, "only the shared side answers");
        self.decide_recording(&a, id, allow).await
    }

    async fn decide_recording(&self, a: &Active, id: u32, allowed: bool) -> Result<()> {
        {
            let mut p = a.peer_recording.lock().unwrap();
            if p.state != PeerState::Asked(id) {
                return Ok(()); // answered or taken back already
            }
            if allowed {
                p.state = PeerState::On(id);
            } else {
                p.state = PeerState::Off;
                p.refused = Some(Instant::now());
            }
        }
        tracing::info!("recording {}", if allowed { "allowed" } else { "refused" });
        self.emit("recording-asked", None::<u32>);
        if allowed {
            self.note(a, |e| e.push(What::Recording));
            // The sign is up before the first recorded frame.
            self.show_recording(true);
        }
        a.session
            .send(&ControlMessage::RecordingAnswer { id, allowed })
            .await
    }

    /// Host: take the permission back.
    pub async fn stop_peer_recording(&self) -> Result<()> {
        let a = self.active()?;
        let id = {
            let mut p = a.peer_recording.lock().unwrap();
            let PeerState::On(id) = p.state else {
                return Ok(());
            };
            p.state = PeerState::Off;
            p.refused = Some(Instant::now());
            id
        };
        self.show_recording(false);
        a.session
            .send(&ControlMessage::RecordingAnswer { id, allowed: false })
            .await
    }

    /// Host: the viewer ended its recording or took the request back.
    fn recording_over(&self, a: &Active, id: u32) {
        let was = {
            let mut p = a.peer_recording.lock().unwrap();
            if p.state != PeerState::On(id) && p.state != PeerState::Asked(id) {
                return;
            }
            std::mem::take(&mut p.state)
        };
        if was == PeerState::On(id) {
            self.show_recording(false);
        } else {
            self.emit("recording-asked", None::<u32>);
        }
    }

    /// Host: the sign on the bar.
    fn show_recording(&self, on: bool) {
        self.emit("peer-recording", on);
        self.fit_bar(on);
    }

    /// Host: room on the bar for what it says about recordings and
    /// screenshots; `show` brings a minimized bar back.
    fn fit_bar(&self, show: bool) {
        let Some(bar) = self.app.get_webview_window(BAR_WINDOW) else {
            return;
        };
        if show && bar.is_minimized().unwrap_or(false) {
            show_without_focus(&bar);
        }
        // The bar's middle stays where it is.
        let (Ok(size), Ok(pos), Ok(sf)) =
            (bar.inner_size(), bar.outer_position(), bar.scale_factor())
        else {
            return;
        };
        let width = (self.bar_width() * sf).round() as u32;
        let x = pos.x + (size.width as i32 - width as i32) / 2;
        let _ = bar.set_size(tauri::PhysicalSize::new(width, size.height));
        let _ = bar.set_position(tauri::PhysicalPosition::new(x, pos.y));
    }

    fn bar_width(&self) -> f64 {
        let sign = self.active().is_ok_and(|a| {
            let p = a.peer_recording.lock().unwrap();
            matches!(p.state, PeerState::On(_)) || p.notice.is_some()
        });
        BAR_SIZE.0 + if sign { BAR_SIGN_WIDTH } else { 0.0 }
    }

    // ----- screenshots -----

    /// Viewer: ask for one screenshot. It is taken on the other side's yes.
    pub async fn ask_screenshot(self: &Arc<Self>) -> Result<()> {
        let a = self.active()?;
        anyhow::ensure!(a.role == Role::Viewer, "not viewing");
        if !a.knows_recording.load(Ordering::Relaxed) {
            // As for recordings: nobody there could say yes.
            self.emit(
                "screenshot",
                serde_json::json!({ "state": "off", "reason": "too_old" }),
            );
            return Ok(());
        }
        let id = a.next_recording.fetch_add(1, Ordering::Relaxed);
        {
            let mut shot = a.shot.lock().unwrap();
            if matches!(*shot, Shot::Asking(_)) {
                return Ok(());
            }
            *shot = Shot::Asking(id);
        }
        self.emit("screenshot", serde_json::json!({ "state": "asking" }));
        if let Err(e) = a
            .session
            .send(&ControlMessage::ScreenshotRequest { id })
            .await
        {
            self.shot_off(&a, id, None);
            return Err(e);
        }
        let me = self.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(recorder::ANSWER_TIMEOUT).await;
            if me.shot_off(&a, id, Some("no_answer")) {
                let _ = a
                    .session
                    .send(&ControlMessage::ScreenshotDropped { id })
                    .await;
            }
        });
        Ok(())
    }

    /// Viewer: stop waiting for the answer to request `id`, if we still do.
    fn shot_off(&self, a: &Arc<Active>, id: u32, reason: Option<&str>) -> bool {
        {
            let mut shot = a.shot.lock().unwrap();
            if *shot != Shot::Asking(id) {
                return false;
            }
            *shot = Shot::None;
        }
        if self.is_current(a) {
            self.emit(
                "screenshot",
                serde_json::json!({ "state": "off", "reason": reason }),
            );
        }
        true
    }

    pub async fn drop_screenshot(&self) -> Result<()> {
        let a = self.active()?;
        let Shot::Asking(id) = *a.shot.lock().unwrap() else {
            return Ok(());
        };
        if !self.shot_off(&a, id, None) {
            return Ok(());
        }
        a.session
            .send(&ControlMessage::ScreenshotDropped { id })
            .await
    }

    fn screenshot_answered(&self, a: &Arc<Active>, id: u32, allowed: bool) {
        if !allowed {
            self.shot_off(a, id, Some("refused"));
            return;
        }
        {
            let mut shot = a.shot.lock().unwrap();
            if *shot != Shot::Asking(id) {
                return;
            }
            *shot = Shot::Allowed;
        }
        // The window takes the picture and brings it to save_screenshot.
        self.emit("screenshot", serde_json::json!({ "state": "allowed" }));
    }

    /// Viewer: use up the other side's yes; an error without one.
    pub fn use_screenshot(&self) -> Result<()> {
        let a = self.active()?;
        let mut shot = a.shot.lock().unwrap();
        anyhow::ensure!(*shot == Shot::Allowed, "not allowed");
        *shot = Shot::None;
        Ok(())
    }

    /// Host: the viewer wants a screenshot. The person here decides in a
    /// session they approved; with unattended access, or while they let it
    /// record anyway, it may, and this side is told.
    async fn screenshot_asked(self: &Arc<Self>, a: &Arc<Active>, id: u32) -> Result<()> {
        let mut fresh = false;
        let answer = {
            let mut p = a.peer_recording.lock().unwrap();
            if !a.granted().view {
                Some(false)
            } else if a.unattended || matches!(p.state, PeerState::On(_)) {
                // Many in a row count as one, in the history too.
                fresh = p.notice.is_none();
                p.notice = Some(Instant::now() + recorder::NOTICE);
                Some(true)
            } else if p.busy() {
                Some(false)
            } else {
                p.shot = Some(id);
                None
            }
        };
        if let Some(allowed) = answer {
            if fresh {
                tracing::info!("the viewer takes a screenshot");
                self.note(a, |e| e.push(What::Screenshot));
                self.show_screenshot(a);
            }
            return a
                .session
                .send(&ControlMessage::ScreenshotAnswer { id, allowed })
                .await;
        }
        self.show_main();
        self.emit(
            "recording-asked",
            serde_json::json!({ "id": id, "shot": true }),
        );
        let (me, a) = (self.clone(), a.clone());
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(recorder::ASK_TIMEOUT).await;
            if me.is_current(&a)
                && let Err(e) = me.decide_screenshot(&a, id, false).await
            {
                tracing::debug!("screenshot answer: {e:#}");
            }
        });
        Ok(())
    }

    /// Host: say on the bar, for a while, that a screenshot was taken.
    fn show_screenshot(self: &Arc<Self>, a: &Arc<Active>) {
        self.emit("peer-screenshot", true);
        self.fit_bar(true);
        let (me, a) = (self.clone(), a.clone());
        tauri::async_runtime::spawn(async move {
            loop {
                let left = {
                    let mut p = a.peer_recording.lock().unwrap();
                    let left = p
                        .notice
                        .map(|t| t.saturating_duration_since(Instant::now()))
                        .unwrap_or_default();
                    if left.is_zero() {
                        p.notice = None;
                    }
                    left
                };
                if left.is_zero() {
                    break;
                }
                tokio::time::sleep(left).await;
            }
            if me.is_current(&a) {
                me.emit("peer-screenshot", false);
                me.fit_bar(false);
            }
        });
    }

    /// Host: the person here answered screenshot request `id`.
    pub async fn answer_screenshot(&self, id: u32, allow: bool) -> Result<()> {
        let a = self.active()?;
        anyhow::ensure!(a.role == Role::Host, "only the shared side answers");
        self.decide_screenshot(&a, id, allow).await
    }

    async fn decide_screenshot(&self, a: &Active, id: u32, allowed: bool) -> Result<()> {
        {
            let mut p = a.peer_recording.lock().unwrap();
            if p.shot != Some(id) {
                return Ok(()); // answered or taken back already
            }
            p.shot = None;
            if !allowed {
                p.refused = Some(Instant::now());
            }
        }
        tracing::info!("screenshot {}", if allowed { "allowed" } else { "refused" });
        self.emit("recording-asked", None::<u32>);
        if allowed {
            self.note(a, |e| e.push(What::Screenshot));
        }
        a.session
            .send(&ControlMessage::ScreenshotAnswer { id, allowed })
            .await
    }

    /// Host: is this screen being recorded?
    pub fn peer_recording(&self) -> bool {
        self.active().is_ok_and(|a| {
            let state = a.peer_recording.lock().unwrap().state;
            matches!(state, PeerState::On(_))
        })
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

    /// Viewer: send the Windows key and other system shortcuts to the other
    /// side (`on`) while the viewer has focus and we may control, or give
    /// them back to this computer.
    pub fn set_key_grab(self: &Arc<Self>, on: bool) -> Result<()> {
        let a = self.active()?;
        let on = on && a.role == Role::Viewer && a.granted().control;
        #[cfg(windows)]
        {
            let mut grab = a.key_grab.lock().unwrap();
            if let Some(helper) = grab.as_mut() {
                if helper.set_active(on) {
                    tracing::info!(
                        "system keys: {}",
                        if on { "to the other side" } else { "here" }
                    );
                    return Ok(());
                }
                tracing::warn!("system keys: the helper ended, starting it again");
                grab.take();
            }
            if !on {
                return Ok(());
            }
            let window = a.view_window.load(Ordering::Relaxed);
            anyhow::ensure!(window != 0, "no viewer window");
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
            *grab = Some(crate::keygrab::Helper::spawn(window, move |ev| {
                let _ = tx.send(ev);
            })?);
            tracing::info!("system keys: to the other side");
            let session = a.session.clone();
            tauri::async_runtime::spawn(async move {
                // Ends with the helper (its reader thread owns the sender).
                while let Some(ev) = rx.recv().await {
                    if session.send(&ControlMessage::Input(ev)).await.is_err() {
                        break;
                    }
                }
            });
        }
        #[cfg(not(windows))]
        let _ = on;
        Ok(())
    }

    /// Viewer: mouse and keyboard go to the other side, but only while they
    /// are meant for the viewer window. The page hears the mouse move over it
    /// also when another program is in use, and can be left with the keyboard
    /// when a game comes up over or next to it.
    pub async fn send_input(&self, events: Vec<InputEvent>) -> Result<()> {
        let a = self.active()?;
        anyhow::ensure!(a.role == Role::Viewer, "not viewing");
        for ev in events {
            let release = matches!(
                ev,
                InputEvent::MouseButton { down: false, .. }
                    | InputEvent::Key { down: false, .. }
                    | InputEvent::ReleaseAll
            );
            if !release {
                let ours = a.view_in_use();
                let was = a.sending.swap(ours, Ordering::Relaxed);
                if !ours {
                    if was {
                        a.session
                            .send(&ControlMessage::Input(InputEvent::ReleaseAll))
                            .await?;
                    }
                    if matches!(ev, InputEvent::Key { .. }) {
                        a.hand_keyboard_over();
                    }
                    continue;
                }
            }
            a.session.send(&ControlMessage::Input(ev)).await?;
        }
        Ok(())
    }

    /// The main window, for Windows' question about administrator rights.
    pub fn main_handle(&self) -> Option<isize> {
        #[cfg(windows)]
        return Some(self.app.get_webview_window("main")?.hwnd().ok()?.0 as isize);
        #[cfg(not(windows))]
        None
    }

    // ----- files -----

    pub async fn send_files(&self, paths: Vec<PathBuf>) -> Result<u64> {
        let a = self.active()?;
        anyhow::ensure!(a.granted().file_transfer, "file transfer not permitted");
        let prepared = a
            .node
            .transfer()
            .prepare(a.session.remote(), &paths)
            .await?;
        let offer = self.register_offer(&a, &prepared);
        let id = offer.id;
        a.session.send(&ControlMessage::FileOffer(offer)).await?;
        Ok(id)
    }

    /// Enter prepared files as an outgoing offer: its id, history, the UI and
    /// the revoking when it ends are the same whatever message carries it.
    fn register_offer(&self, a: &Arc<Active>, prepared: &peerdesk_transfer::Prepared) -> FileOffer {
        // Odd ids from the host, even from the viewer: a cancel for an offer
        // can never be mistaken for one going the other way.
        let n = a.next_offer.fetch_add(1, Ordering::Relaxed) + 1;
        let id = n * 2 + u64::from(a.role == Role::Host);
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
        tracing::info!(
            "offering {} file(s), {} bytes",
            offer.files.len(),
            offer.total_bytes
        );
        self.note(a, |e| {
            e.push(What::Files(Files::new(
                Dir::Out,
                id,
                &offer.files,
                offer.total_bytes,
            )))
        });
        self.emit("file-sending", offer.clone());
        offer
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
            self.note_files(&a, Dir::In, id, FileState::Declined);
            return a.session.send(&ControlMessage::FileCancel { id }).await;
        }
        self.accept_files(a, offer, None).await?;
        Ok(())
    }

    /// Say yes to a stored offer and download it (a person pressed Accept, or
    /// the session takes offers by itself). The files go to the downloads
    /// folder, or into `cache` (a paste of the shared clipboard: a private
    /// folder, not presented as a place to look in). The task ends with
    /// whether it worked.
    async fn accept_files(
        self: &Arc<Self>,
        a: Arc<Active>,
        offer: FileOffer,
        cache: Option<PathBuf>,
    ) -> Result<tauri::async_runtime::JoinHandle<bool>> {
        let id = offer.id;
        a.session.send(&ControlMessage::FileAccept { id }).await?;
        self.note_files(&a, Dir::In, id, FileState::Accepted);
        let (stop_tx, stop) = tokio::sync::oneshot::channel();
        a.downloading.lock().unwrap().insert(id, stop_tx);
        let me = self.clone();
        Ok(tauri::async_runtime::spawn(async move {
            let dest = cache.clone().unwrap_or_else(|| a.downloads.clone());
            let res = me.download(&a, &offer, stop, &dest).await;
            a.incoming.lock().unwrap().remove(&id);
            a.downloading.lock().unwrap().remove(&id);
            match res {
                Ok(paths) => {
                    let _ = a.session.send(&ControlMessage::FileDone { id }).await;
                    me.note(&a, |e| {
                        if let Some(f) = e.files_mut(Dir::In, id) {
                            // Files in the paste folder are not for opening.
                            if cache.is_none() {
                                f.saved(&paths);
                            }
                            f.set(FileState::Done);
                        }
                    });
                    me.emit(
                        "file-received",
                        serde_json::json!({
                            "id": id,
                            "paths": paths,
                            "dir": a.downloads,
                            "paste": cache.is_some(),
                        }),
                    );
                    true
                }
                Err(e) => {
                    let _ = a.session.send(&ControlMessage::FileCancel { id }).await;
                    if e.is::<Cancelled>() {
                        me.note_files(&a, Dir::In, id, FileState::Cancelled);
                        me.emit_cancelled(id, "in");
                    } else {
                        tracing::warn!("receiving files failed: {e:#}");
                        me.note_files(&a, Dir::In, id, FileState::Failed);
                        me.emit(
                            "file-failed",
                            serde_json::json!({ "id": id, "error": format!("{e:#}") }),
                        );
                    }
                    false
                }
            }
        }))
    }

    /// Stop one transfer from this side: `dir` "out" (we send) or "in" (we
    /// receive). The peer is told, so its side stops too.
    pub async fn cancel_file(&self, id: u64, dir: &str) -> Result<()> {
        let a = self.active()?;
        if dir == "out" {
            let root = a.outgoing.lock().unwrap().remove(&id);
            if let Some(root) = root {
                a.node.transfer().revoke(root);
                self.note_files(&a, Dir::Out, id, FileState::Cancelled);
                a.session.send(&ControlMessage::FileCancel { id }).await?;
                self.emit_cancelled(id, "out");
            }
        } else {
            let stop = a.downloading.lock().unwrap().remove(&id);
            // The download task tells the peer and the UI.
            if let Some(stop) = stop {
                let _ = stop.send(());
            }
        }
        Ok(())
    }

    /// Stop the transfers of this session, both ways, that `p` does not allow.
    async fn cancel_forbidden_files(&self, a: &Arc<Active>, p: Permissions) {
        let pasting = a.pasting.lock().unwrap().clone();
        let forbidden = |id: &u64| !filesclip::may_transfer(p, pasting.contains(id));
        let outgoing: Vec<(u64, Hash)> = a
            .outgoing
            .lock()
            .unwrap()
            .extract_if(|id, _| forbidden(id))
            .collect();
        for (id, root) in outgoing {
            a.node.transfer().revoke(root);
            self.note_files(a, Dir::Out, id, FileState::Cancelled);
            let _ = a.session.send(&ControlMessage::FileCancel { id }).await;
            self.emit_cancelled(id, "out");
        }
        let stops: HashMap<u64, _> = a
            .downloading
            .lock()
            .unwrap()
            .extract_if(|id, _| forbidden(id))
            .collect();
        // Offers still waiting for an answer (running downloads report themselves).
        let waiting: Vec<u64> = a
            .incoming
            .lock()
            .unwrap()
            .keys()
            .copied()
            .filter(|id| forbidden(id) && !stops.contains_key(id))
            .collect();
        for stop in stops.into_values() {
            let _ = stop.send(());
        }
        for id in waiting {
            a.incoming.lock().unwrap().remove(&id);
            self.note_files(a, Dir::In, id, FileState::Cancelled);
            let _ = a.session.send(&ControlMessage::FileCancel { id }).await;
            self.emit_cancelled(id, "in");
        }
    }

    fn emit_cancelled(&self, id: u64, dir: &str) {
        self.emit(
            "file-cancelled",
            serde_json::json!({ "id": id, "dir": dir }),
        );
    }

    async fn download(
        &self,
        a: &Arc<Active>,
        offer: &FileOffer,
        stop: tokio::sync::oneshot::Receiver<()>,
        dest: &std::path::Path,
    ) -> Result<Vec<PathBuf>> {
        let transfer = a.node.transfer();
        let root = Hash::from_bytes(offer.root);
        let id = offer.id;
        let total = offer.total_bytes;
        // What the person agreed to; the transfer is held to it.
        let offered: Vec<peerdesk_transfer::Entry> = offer
            .files
            .iter()
            .map(|f| peerdesk_transfer::Entry {
                name: f.name.clone(),
                size: f.size,
            })
            .collect();
        let limit = peerdesk_transfer::Transfer::download_limit(&offered);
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
            r = transfer.download(a.session.remote(), root, limit, |n| done.store(n, Ordering::Relaxed)) => r,
            _ = a.session.closed() => Err(anyhow!("peer disconnected")),
            _ = stop => Err(Cancelled.into()),
        };
        progress.abort();
        res?;
        // The host may have switched the permission off while this ran.
        let pasted = a.pasting.lock().unwrap().contains(&id);
        if !filesclip::may_transfer(a.granted(), pasted) {
            return Err(Cancelled.into());
        }
        transfer.export(root, &offered, dest).await
    }

    // ----- clipboard -----

    /// A text from the peer. Put on the clipboard in a task of its own (it
    /// waits for the poll to finish a reading); only the latest one counts.
    fn text_arrived(&self, a: &Arc<Active>, text: String) {
        let number = {
            let mut c = a.clipboard.lock().unwrap();
            c.received += 1;
            c.received
        };
        // A text is newer than a picture still on its way.
        {
            let mut s = a.image.lock().unwrap();
            s.last = None;
            let old = s.give_up_fetch();
            drop(s);
            abort_all(old);
        }
        let a = a.clone();
        tauri::async_runtime::spawn(async move {
            let _gate = a.text_gate.lock().await;
            if a.clipboard.lock().unwrap().received != number {
                return;
            }
            let copy = text.clone();
            let put = tauri::async_runtime::spawn_blocking(move || {
                arboard::Clipboard::new()
                    .and_then(|mut cb| cb.set_text(copy))
                    .is_ok()
            })
            .await
            .unwrap_or(false);
            if put {
                a.clipboard.lock().unwrap().text.received(text);
            }
        });
    }

    fn spawn_clipboard_sync(self: &Arc<Self>, a: &Arc<Active>) {
        let me = self.clone();
        let a = a.clone();
        tauri::async_runtime::spawn(async move {
            // The first reading that works is the starting point: only changes
            // made during the session are shared, not whatever was on the
            // clipboard before.
            while me.is_current(&a) {
                let text = {
                    let _gate = a.text_gate.lock().await;
                    // An older peer gets no files, so it may still have the text.
                    let files_win = a.files_clip.load(Ordering::Relaxed);
                    let reading =
                        tauri::async_runtime::spawn_blocking(move || read_text(files_win))
                            .await
                            .unwrap_or(Reading::Unknown);
                    a.clipboard.lock().unwrap().text.observe(reading)
                };
                if text.is_some() {
                    a.image.lock().unwrap().last = None;
                }
                if let Some(text) = text
                    && a.granted().clipboard
                    && a.session
                        .send(&ControlMessage::Clipboard(text))
                        .await
                        .is_err()
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(700)).await;
            }
        });
    }
}

/// One look at the text on the clipboard. With `files_win`, text lying beside
/// copied files (their path, from some programs) is not taken for a copied
/// text: sent over, it would replace the files on the peer's clipboard.
fn read_text(files_win: bool) -> Reading {
    match arboard::Clipboard::new().and_then(|mut cb| cb.get_text()) {
        // Looked at after the reading: a copy made in between counts too.
        Ok(_) if files_win && peerdesk_clipboard::holds_files() => Reading::NoText,
        // Copied on another computer, not here (see `filled_by_sharer`).
        Ok(_) if peerdesk_clipboard::filled_by_sharer() => Reading::NoText,
        Ok(text) => Reading::Text(text),
        Err(arboard::Error::ContentNotAvailable) => Reading::NoText,
        Err(_) => Reading::Unknown,
    }
}

/// Remove what is in the paste folder now (listed here, removed in the
/// background: a session that begins meanwhile makes folders of its own).
fn remove_paste_folders() {
    let Ok(entries) = std::fs::read_dir(paste_dir()) else {
        return;
    };
    let kept = HANDED_OUT.lock().unwrap().clone();
    let folders: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| !kept.contains(p))
        .collect();
    tauri::async_runtime::spawn_blocking(move || {
        for folder in folders {
            remove_folder(&folder);
        }
    });
}
// ----- shared file clipboard -----

/// What the clipboard thread tells us. It holds the session weakly: the
/// session owns the clipboard, not the other way round.
struct ClipEvents {
    core: std::sync::Weak<Core>,
    active: std::sync::Weak<Active>,
}

impl ClipEvents {
    fn session(&self) -> Option<(Arc<Core>, Arc<Active>)> {
        Some((self.core.upgrade()?, self.active.upgrade()?))
    }
}

impl peerdesk_clipboard::Events for ClipEvents {
    fn copied(&self, copied: peerdesk_clipboard::Copied) {
        // On the clipboard thread: nothing to wait for here.
        if let Some((core, a)) = self.session() {
            core.image_local_change(&a);
            tauri::async_runtime::spawn(async move { core.clip_copied(&a, copied).await });
        }
    }

    fn replaced(&self) {
        if let Some((core, a)) = self.session() {
            core.image_local_change(&a);
            tauri::async_runtime::spawn(async move { core.clip_replaced(&a).await });
        }
    }

    fn fetch(&self, id: u64) -> Result<PathBuf> {
        let (core, a) = self.session().context("the session is over")?;
        tauri::async_runtime::block_on(core.clip_fetch(&a, id))
    }

    fn pasted(&self, id: u64, moved: bool) {
        if let Some((core, a)) = self.session() {
            tauri::async_runtime::spawn(async move { core.clip_pasted_here(&a, id, moved).await });
        }
    }

    fn released(&self, id: u64) {
        if let (Some((_, a)), Ok(seq)) = (self.session(), u32::try_from(id)) {
            let folder = a.clip.lock().unwrap().released(seq);
            remove_cache(folder);
        }
    }

    fn handed_out(&self, id: u64) {
        if let (Some((_, a)), Ok(seq)) = (self.session(), u32::try_from(id)) {
            let c = a.clip.lock().unwrap();
            let current = c.theirs.as_ref().filter(|t| t.seq == seq);
            let folder = current
                .and_then(|t| t.cache.clone())
                .or_else(|| c.retired.get(&seq).cloned());
            HANDED_OUT.lock().unwrap().extend(folder);
        }
    }

    fn not_here_yet(&self, _id: u64) {
        if let Some((core, _)) = self.session() {
            core.emit("file-clip-not-here-yet", ());
        }
    }

    fn picture(&self, picture: peerdesk_clipboard::Picture) {
        // Numbered and kept here, in order with the `replaced` that came just
        // before. One task encodes, however fast pictures are copied.
        if let Some((core, a)) = self.session() {
            let start = a.image.lock().unwrap().copied(picture);
            if start {
                tauri::async_runtime::spawn(async move { core.image_encode(&a).await });
            }
        }
    }

    fn picture_too_big(&self) {
        if let Some((core, a)) = self.session() {
            core.image_too_big(&a);
        }
    }
}

impl Core {
    /// Start the clipboard thread of a new session (both roles). Files that
    /// were on the clipboard before are not shared, as with text.
    fn start_file_clipboard(self: &Arc<Self>, a: &Arc<Active>) {
        let jobs = filesclip::Jobs::new();
        a.clip.lock().unwrap().jobs = Some(jobs.clone());
        let events = Arc::new(ClipEvents {
            core: Arc::downgrade(self),
            active: Arc::downgrade(a),
        });
        let active = Arc::downgrade(a);
        tauri::async_runtime::spawn(async move {
            let started = tauri::async_runtime::spawn_blocking(move || {
                let files = peerdesk_clipboard::ClipFiles::start(events)?;
                files.watch_pictures(imageclip::limits());
                Ok::<_, anyhow::Error>(files)
            })
            .await;
            let files = match started {
                Ok(Ok(files)) => Some(Arc::new(files)),
                Ok(Err(e)) => {
                    tracing::warn!("the shared file clipboard is not available: {e:#}");
                    None
                }
                Err(_) => None,
            };
            // One job at a time; only the latest one waits (see `Jobs`).
            while let Some(job) = jobs.next().await {
                let Some(files) = files.clone() else { continue };
                if let Job::Picture {
                    number,
                    png,
                    pixels,
                } = job
                {
                    let Some(a) = active.upgrade() else { continue };
                    // A newer announcement, a text or a permission change may
                    // have come while this one waited.
                    if a.image.lock().unwrap().incoming != number {
                        continue;
                    }
                    let size = (pixels.width, pixels.height);
                    let put = tauri::async_runtime::spawn_blocking(move || {
                        files.set_picture(png, pixels)
                    })
                    .await;
                    match put {
                        Ok(Ok(())) => tracing::info!(
                            "the peer's picture is on the clipboard ({}x{})",
                            size.0,
                            size.1
                        ),
                        Ok(Err(e)) => {
                            tracing::warn!("putting the peer's picture on the clipboard: {e:#}");
                            let mut s = a.image.lock().unwrap();
                            if s.incoming == number {
                                s.last = None;
                            }
                        }
                        Err(_) => {}
                    }
                    tokio::time::sleep(filesclip::JOB_GAP).await;
                    continue;
                }
                let _ = tauri::async_runtime::spawn_blocking(move || match job {
                    Job::Offer {
                        id,
                        files: list,
                        cut,
                    } => {
                        let list = list
                            .into_iter()
                            .map(|f| peerdesk_clipboard::RemoteFile {
                                name: f.name,
                                size: f.size,
                            })
                            .collect();
                        if let Err(e) = files.offer(id, list, cut) {
                            tracing::warn!("putting files on the clipboard: {e:#}");
                        }
                    }
                    Job::Withdraw => files.withdraw(),
                    Job::Clear => files.clear(),
                    Job::Picture { .. } => {}
                })
                .await;
                // Never two jobs closer than this: a peer that announces in a
                // flood cannot hammer the clipboard.
                tokio::time::sleep(filesclip::JOB_GAP).await;
            }
            // The session is over; dropping the handle waits for the thread.
            if let Some(files) = files {
                let _ = tauri::async_runtime::spawn_blocking(move || drop(files)).await;
            }
        });
    }

    fn clip_job(&self, a: &Active, job: Job) {
        // Files or nothing take the clipboard from a shared picture.
        if !matches!(job, Job::Picture { .. }) {
            a.image.lock().unwrap().last = None;
        }
        if let Some(jobs) = &a.clip.lock().unwrap().jobs {
            jobs.put(job);
        }
    }

    /// Forget both announcements and take ours off the clipboard: a needed
    /// permission went away (`end` false) or the session is over. Pastes
    /// waiting for an offer fail first, since a blocked paste keeps the
    /// clipboard thread busy.
    fn clip_stop(&self, a: &Active, end: bool) {
        let caches = {
            let mut c = a.clip.lock().unwrap();
            c.fetching.clear();
            c.ours = None;
            // A listing still running is given up.
            c.last_seq = c.last_seq.wrapping_add(1);
            if let Some(jobs) = &c.jobs {
                jobs.put(Job::Clear);
                if end {
                    jobs.close();
                }
            }
            c.take_caches()
        };
        for folder in caches {
            remove_cache(Some(folder));
        }
        if end {
            // One session at a time: whatever is in there is this session's.
            remove_paste_folders();
        }
    }

    /// The user copied or cut files here.
    async fn clip_copied(self: &Arc<Self>, a: &Arc<Active>, copied: peerdesk_clipboard::Copied) {
        if filesclip::current_mode() == filesclip::Mode::ReceiveOnly || !self.is_current(a) {
            return;
        }
        // What the clipboard holds now is ours: the peer's files are gone from it.
        let gone = a.clip.lock().unwrap().set_theirs(None);
        remove_cache(gone);
        // An older version would end the connection over the announcement.
        if !a.files_clip.load(Ordering::Relaxed) {
            tracing::info!("copied files not shared: the peer's version does not know them");
            return;
        }
        if !filesclip::allowed(a.granted()) {
            tracing::info!("copied files not shared: copy and paste is not allowed");
            return;
        }
        // Numbered before the (slow) listing, so a later copy always wins.
        let seq = {
            let mut c = a.clip.lock().unwrap();
            c.last_seq = c.last_seq.wrapping_add(1);
            c.last_seq
        };
        let paths = copied.paths.clone();
        let listing = tauri::async_runtime::spawn_blocking(move || {
            peerdesk_transfer::list_limited(&paths, peerdesk_proto::MAX_CLIP_FILES)
        })
        .await;
        let files: Vec<FileEntry> = match listing {
            Ok(Ok(peerdesk_transfer::Listing::Files(files, hollow))) => {
                let mut hollow: Vec<_> = hollow
                    .into_iter()
                    .map(|name| FileEntry {
                        name: name + "/",
                        size: 0,
                    })
                    .collect();
                // An older version would turn down the files with them.
                if !hollow.is_empty() && !a.folders_clip.load(Ordering::Relaxed) {
                    self.emit("file-clip-folders-need-update", ());
                    hollow.clear();
                    if files.is_empty() {
                        return self.clip_not_shared(a, seq).await;
                    }
                }
                files
                    .into_iter()
                    .map(|e| FileEntry {
                        name: e.name,
                        size: e.size,
                    })
                    .chain(hollow)
                    .collect()
            }
            Ok(Ok(peerdesk_transfer::Listing::TooMany)) => {
                self.emit("file-clip-too-many", ());
                return self.clip_not_shared(a, seq).await;
            }
            Ok(Err(e)) => {
                tracing::info!("copied files not shared: {e:#}");
                self.emit("file-clip-not-shared", ());
                return self.clip_not_shared(a, seq).await;
            }
            Err(_) => return self.clip_not_shared(a, seq).await,
        };
        if files.is_empty() {
            // Links and the like only.
            tracing::info!("copied files not shared: nothing in them can be sent");
            self.emit("file-clip-not-shared", ());
            return self.clip_not_shared(a, seq).await;
        }
        if let Some(name) = filesclip::refused_name(&files) {
            self.emit("file-clip-bad-name", peerdesk_transfer::shown(name));
            return self.clip_not_shared(a, seq).await;
        }
        // The peer would turn it down without a word.
        if let Err(why) = filesclip::check_announcement(&files) {
            tracing::info!("copied files not shared: {why}");
            self.emit("file-clip-not-shared", ());
            return self.clip_not_shared(a, seq).await;
        }
        let Some(msg) = filesclip::announcement(seq, copied.cut, files.clone()) else {
            // The names alone are more than one message holds.
            self.emit("file-clip-too-many", ());
            return self.clip_not_shared(a, seq).await;
        };
        {
            let mut c = a.clip.lock().unwrap();
            if c.last_seq != seq || !self.is_current(a) || !filesclip::allowed(a.granted()) {
                return;
            }
            c.ours = Some(Ours {
                seq,
                cut: copied.cut,
                paths: copied.paths,
                files,
                offer: None,
                preparing: false,
                accepted: false,
                delivered: false,
                recycled: false,
                prepares: 0,
            });
        }
        a.image.lock().unwrap().last = None;
        tracing::info!("announced copied files (number {seq})");
        if let Err(e) = a.session.send(&msg).await {
            tracing::debug!("announcing copied files: {e:#}");
        }
    }

    /// What was copied under number `seq` cannot be shared. What we announced
    /// before is no longer on the clipboard either, so it is taken back:
    /// otherwise the peer would paste the files copied earlier, and an earlier
    /// cut would still go.
    async fn clip_not_shared(&self, a: &Arc<Active>, seq: u32) {
        self.clip_withdraw(a, |c| c.last_seq == seq).await;
    }

    /// The peer announced what it copied.
    async fn clip_announced(&self, a: &Arc<Active>, seq: u32, cut: bool, files: Vec<FileEntry>) {
        if !filesclip::allowed(a.granted()) {
            return;
        }
        if files.is_empty() {
            // Taken back.
            let gone = a.clip.lock().unwrap().set_theirs(None);
            remove_cache(gone);
            self.clip_job(a, Job::Withdraw);
            return;
        }
        if let Err(why) = filesclip::check_announcement(&files) {
            tracing::warn!("ignored the peer's copied files: {why}");
            return;
        }
        // Newer than a picture still on its way.
        let old = {
            let mut s = a.image.lock().unwrap();
            s.give_up_fetch()
        };
        abort_all(old);
        let put = filesclip::current_mode() != filesclip::Mode::SendOnly;
        let gone = {
            let mut c = a.clip.lock().unwrap();
            let gone = c.set_theirs(Some(Theirs {
                seq,
                cut,
                files: files.clone(),
                cache: None,
                pasted_sent: false,
            }));
            if put {
                // Their files take our clipboard: ours are no longer on it,
                // and a listing still running is given up. The peer is not
                // told; a fetch for ours now finds nothing.
                c.ours = None;
                c.last_seq = c.last_seq.wrapping_add(1);
            }
            gone
        };
        remove_cache(gone);
        if put {
            self.clip_job(
                a,
                Job::Offer {
                    id: u64::from(seq),
                    files,
                    cut,
                },
            );
        }
    }

    /// The peer pasted what it announced: offer the files. Only decides here;
    /// hashing the files can take minutes, and the session loop that calls
    /// this must keep serving everything else meanwhile.
    async fn clip_serve(self: &Arc<Self>, a: &Arc<Active>, seq: u32) -> Result<()> {
        if !filesclip::allowed(a.granted()) {
            return Ok(());
        }
        enum Plan {
            Refuse,
            Resend(FileOffer),
            Wait,
            Prepare(Vec<PathBuf>, Vec<FileEntry>),
        }
        let plan = {
            let mut c = a.clip.lock().unwrap();
            if !filesclip::may_fetch(c.ours.as_ref(), seq) {
                Plan::Refuse
            } else {
                let o = c.ours.as_mut().expect("checked above");
                match &o.offer {
                    // `clip` first, then `outgoing`: never the other way round.
                    Some(offer) if a.outgoing.lock().unwrap().contains_key(&offer.id) => {
                        Plan::Resend(offer.clone())
                    }
                    _ if o.preparing => Plan::Wait,
                    _ if !filesclip::may_prepare(o) => Plan::Refuse,
                    _ => {
                        o.preparing = true;
                        o.prepares += 1;
                        Plan::Prepare(o.paths.clone(), o.files.clone())
                    }
                }
            }
        };
        let offer = match plan {
            Plan::Wait => return Ok(()),
            Plan::Refuse => None,
            Plan::Resend(offer) => Some(offer),
            Plan::Prepare(paths, announced) => {
                let (me, a) = (self.clone(), a.clone());
                tauri::async_runtime::spawn(async move {
                    me.clip_prepare_and_offer(&a, seq, &paths, &announced).await;
                });
                return Ok(());
            }
        };
        a.session
            .send(&ControlMessage::ClipboardOffer { seq, offer })
            .await
    }

    /// Prepare the announced files like `send_files` does, enter them as an
    /// outgoing offer if they are still what was announced, and answer.
    async fn clip_prepare_and_offer(
        &self,
        a: &Arc<Active>,
        seq: u32,
        paths: &[PathBuf],
        announced: &[FileEntry],
    ) {
        let offer = self.clip_prepare(a, seq, paths, announced).await;
        if let Some(o) = a
            .clip
            .lock()
            .unwrap()
            .ours
            .as_mut()
            .filter(|o| o.seq == seq)
        {
            o.preparing = false;
            o.offer = offer.clone();
            o.accepted = false;
        }
        if let Err(e) = a
            .session
            .send(&ControlMessage::ClipboardOffer { seq, offer })
            .await
        {
            tracing::debug!("answering a paste: {e:#}");
        }
    }

    async fn clip_prepare(
        &self,
        a: &Arc<Active>,
        seq: u32,
        paths: &[PathBuf],
        announced: &[FileEntry],
    ) -> Option<FileOffer> {
        let prepared = match a.node.transfer().prepare(a.session.remote(), paths).await {
            Ok(p) => p,
            Err(e) => {
                tracing::warn!("copied files cannot be offered: {e:#}");
                return None;
            }
        };
        let listed: Vec<FileEntry> = prepared
            .entries
            .iter()
            .map(|e| FileEntry {
                name: e.name.clone(),
                size: e.size,
            })
            .collect();
        let current = filesclip::may_fetch(a.clip.lock().unwrap().ours.as_ref(), seq)
            && filesclip::allowed(a.granted())
            && self.is_current(a);
        if !current || !filesclip::same_files(announced, &listed) {
            tracing::warn!("copied files changed since they were announced");
            a.node.transfer().revoke(prepared.root);
            return None;
        }
        let offer = self.register_offer(a, &prepared);
        a.pasting.lock().unwrap().insert(offer.id);
        Some(offer)
    }

    /// The peer's answer to our fetch.
    async fn clip_offer_arrived(&self, a: &Arc<Active>, seq: u32, offer: Option<FileOffer>) {
        if !filesclip::allowed(a.granted()) {
            return;
        }
        let waiting = a.clip.lock().unwrap().fetching.remove(&seq);
        match (waiting, offer) {
            (Some(tx), offer) => {
                let _ = tx.send(offer);
            }
            // Nobody asked: it is not taken.
            (None, Some(offer)) => {
                tracing::debug!("an offer nobody asked for");
                let _ = a
                    .session
                    .send(&ControlMessage::FileCancel { id: offer.id })
                    .await;
            }
            (None, None) => {}
        }
    }

    /// Somebody pastes the peer's files here: ask for them, take the offer
    /// and return the folder they were saved in. Runs on a worker thread of
    /// the clipboard crate, so it may take as long as the transfer does.
    async fn clip_fetch(self: &Arc<Self>, a: &Arc<Active>, id: u64) -> Result<PathBuf> {
        let seq = u32::try_from(id).context("not an announcement of the peer")?;
        if let Some(folder) = self.clip_only_folders(a, seq)? {
            return Ok(folder);
        }
        let (tx, rx) = tokio::sync::oneshot::channel();
        {
            let mut c = a.clip.lock().unwrap();
            anyhow::ensure!(filesclip::allowed(a.granted()), "not permitted");
            anyhow::ensure!(
                c.theirs.as_ref().is_some_and(|t| t.seq == seq),
                "the announcement is gone"
            );
            c.fetching.insert(seq, tx);
        }
        let result = self.clip_receive(a, seq, rx).await;
        a.clip.lock().unwrap().fetching.remove(&seq);
        result
    }

    /// Empty folders alone need nothing from the peer: they are made here.
    /// `None` when announcement `seq` holds files too.
    fn clip_only_folders(&self, a: &Active, seq: u32) -> Result<Option<PathBuf>> {
        let mut c = a.clip.lock().unwrap();
        anyhow::ensure!(filesclip::allowed(a.granted()), "not permitted");
        let Some(t) = c.theirs.as_mut().filter(|t| t.seq == seq) else {
            bail!("the announcement is gone");
        };
        if filesclip::real_files(&t.files).next().is_some() {
            return Ok(None);
        }
        let folder = paste_folder(seq);
        t.cache = Some(folder.clone());
        filesclip::make_empty_folders(&t.files, &folder).context("making empty folders")?;
        Ok(Some(folder))
    }

    async fn clip_receive(
        self: &Arc<Self>,
        a: &Arc<Active>,
        seq: u32,
        rx: tokio::sync::oneshot::Receiver<Option<FileOffer>>,
    ) -> Result<PathBuf> {
        a.session
            .send(&ControlMessage::ClipboardFetch { seq })
            .await?;
        let answer = tokio::select! {
            r = tokio::time::timeout(filesclip::OFFER_WAIT, rx) => r,
            _ = a.session.closed() => bail!("peer disconnected"),
        };
        let offer = match answer {
            Err(_) => bail!("the peer did not answer"),
            Ok(Err(_)) => bail!("the paste was called off"),
            Ok(Ok(None)) => bail!("the peer cannot send these files"),
            Ok(Ok(Some(offer))) => offer,
        };
        anyhow::ensure!(filesclip::allowed(a.granted()), "not permitted");
        // The same door as an ordinary offer (not its waiting limit), and it
        // must be the files that were announced. (`clip` first, then `incoming`.)
        let verdict = {
            let mut c = a.clip.lock().unwrap();
            match c.theirs.as_mut().filter(|t| t.seq == seq) {
                None => Err("the announcement is gone"),
                Some(t) => {
                    let mut incoming = a.incoming.lock().unwrap();
                    check_offer(&offer, 0, incoming.contains_key(&offer.id))
                        .and_then(|()| {
                            if filesclip::same_files(&t.files, &offer.files) {
                                Ok(())
                            } else {
                                Err("not the files announced")
                            }
                        })
                        .map(|()| {
                            incoming.insert(offer.id, offer.clone());
                            a.pasting.lock().unwrap().insert(offer.id);
                            let folder = paste_folder(seq);
                            t.cache = Some(folder.clone());
                            (folder, t.files.clone())
                        })
                }
            }
        };
        let (folder, announced) = match verdict {
            Ok(taken) => taken,
            Err(why) => {
                tracing::warn!("turned down the offer for pasted files {}: {why}", offer.id);
                let _ = a
                    .session
                    .send(&ControlMessage::FileCancel { id: offer.id })
                    .await;
                bail!(why);
            }
        };
        // From here on the download runs to its end, even if the peer
        // announces something else meanwhile (the folder is then only retired,
        // until the paste is done with it).
        let result = self.clip_download(a, offer, &folder).await.and_then(|()| {
            filesclip::make_empty_folders(&announced, &folder).context("making empty folders")
        });
        if result.is_err() {
            a.clip.lock().unwrap().forget_cache(&folder);
            remove_cache(Some(folder.clone()));
        }
        result.map(|()| folder)
    }

    async fn clip_download(
        self: &Arc<Self>,
        a: &Arc<Active>,
        offer: FileOffer,
        folder: &std::path::Path,
    ) -> Result<()> {
        let id = offer.id;
        let started = async {
            tokio::fs::create_dir_all(folder)
                .await
                .context("creating the folder for pasted files")?;
            // Shown like an accepted offer; nobody is asked, and the folder
            // is not presented as a place to open.
            self.note(a, |e| {
                e.push(What::Files(Files::new(
                    Dir::In,
                    id,
                    &offer.files,
                    offer.total_bytes,
                )))
            });
            let mut event = serde_json::to_value(&offer)?;
            event["auto"] = true.into();
            self.emit("file-offer", event);
            self.accept_files(a.clone(), offer, Some(folder.to_path_buf()))
                .await
        }
        .await;
        let task = match started {
            Ok(task) => task,
            Err(e) => {
                a.incoming.lock().unwrap().remove(&id);
                return Err(e);
            }
        };
        anyhow::ensure!(task.await.unwrap_or(false), "the files did not arrive");
        // Switched off, or the session over, while it ran: nothing is handed over.
        anyhow::ensure!(
            filesclip::allowed(a.granted()) && self.is_current(a),
            "not permitted any more"
        );
        Ok(())
    }

    /// A paste of the peer's files ended well here.
    async fn clip_pasted_here(&self, a: &Arc<Active>, id: u64, moved: bool) {
        let Ok(seq) = u32::try_from(id) else { return };
        if !moved || !filesclip::allowed(a.granted()) {
            return;
        }
        let tell = {
            let mut c = a.clip.lock().unwrap();
            match c.theirs.as_mut() {
                Some(t) if t.seq == seq && t.cut && !t.pasted_sent => {
                    t.pasted_sent = true;
                    true
                }
                _ => false,
            }
        };
        if tell
            && let Err(e) = a
                .session
                .send(&ControlMessage::ClipboardPasted { seq })
                .await
        {
            tracing::debug!("telling that a cut was pasted: {e:#}");
        }
    }

    /// The peer pasted our cut: the originals go to the Recycle Bin. This
    /// deletes on the peer's say-so, so `may_recycle` holds every condition
    /// (the announcement we still hold, a cut, an offer the peer accepted and
    /// then reported done, and not done before), and it happens once.
    ///
    /// The originals must also still be exactly what was sent: a file added to
    /// a folder since, or something an offer leaves out, would go without the
    /// peer having it. Then all of them stay, and the person is told.
    ///
    /// What these conditions cannot rule out: a peer that lies can make a cut
    /// go to the Recycle Bin without keeping the files. Nothing is ever
    /// deleted for good: it can be taken back out of the bin.
    async fn clip_peer_pasted(self: &Arc<Self>, a: &Arc<Active>, seq: u32) {
        if !filesclip::allowed(a.granted()) {
            return;
        }
        let paths = {
            let mut c = a.clip.lock().unwrap();
            if filesclip::may_recycle(c.ours.as_ref(), seq) {
                c.ours.as_mut().map(|o| {
                    o.recycled = true;
                    let sent: Vec<_> = filesclip::real_files(&o.files)
                        .map(|f| peerdesk_transfer::Entry {
                            name: f.name.clone(),
                            size: f.size,
                        })
                        .collect();
                    let hollow = o.files.iter().filter_map(filesclip::empty_folder);
                    let hollow: Vec<_> = hollow.map(str::to_owned).collect();
                    (o.paths.clone(), sent, hollow)
                })
            } else {
                None
            }
        };
        let Some((paths, sent, hollow)) = paths else {
            tracing::debug!("ignored a pasted note for number {seq}");
            return;
        };
        // Moving can take a while: not on the session loop.
        let (me, a) = (self.clone(), a.clone());
        tauri::async_runtime::spawn(async move {
            tracing::info!(
                "the peer pasted a cut: moving {} item(s) to the Recycle Bin",
                paths.len()
            );
            let moved = tauri::async_runtime::spawn_blocking(move || {
                anyhow::ensure!(
                    peerdesk_transfer::still_exactly(&paths, &sent, &hollow)?,
                    "they are not what was sent any more"
                );
                peerdesk_clipboard::recycle(&paths)
            })
            .await;
            let ok = match moved {
                Ok(Ok(())) => {
                    tracing::info!("the cut files are in the Recycle Bin");
                    true
                }
                Ok(Err(e)) => {
                    tracing::warn!("moving the cut files to the Recycle Bin: {e:#}");
                    false
                }
                Err(e) => {
                    tracing::warn!("moving the cut files to the Recycle Bin: {e}");
                    false
                }
            };
            me.emit("file-clip-recycled", serde_json::json!({ "ok": ok }));
            // Tried once: what we announced is spent, so the peer is told so.
            me.clip_withdraw(&a, |c| c.ours.as_ref().is_some_and(|o| o.seq == seq))
                .await;
        });
    }

    /// The clipboard now holds something that is not ours to share (text, a
    /// picture, nothing...): our announcement is gone from it.
    async fn clip_replaced(&self, a: &Arc<Active>) {
        // In a one-computer test the other copy is what replaces the clipboard.
        if filesclip::current_mode() != filesclip::Mode::Both || !self.is_current(a) {
            return;
        }
        self.clip_withdraw(a, |_| true).await;
    }

    /// Drop our announcement (if `still` holds) and take it back from the
    /// peer with an empty one. A listing still running is given up.
    async fn clip_withdraw(&self, a: &Arc<Active>, still: impl FnOnce(&ClipState) -> bool) {
        let msg = {
            let mut c = a.clip.lock().unwrap();
            if !still(&c) {
                return;
            }
            c.last_seq = c.last_seq.wrapping_add(1);
            let seq = c.last_seq;
            c.ours.take().map(|_| ControlMessage::ClipboardFiles {
                seq,
                cut: false,
                files: Vec::new(),
            })
        };
        let Some(msg) = msg else { return };
        if !filesclip::allowed(a.granted()) {
            return;
        }
        if let Err(e) = a.session.send(&msg).await {
            tracing::debug!("taking back the announcement: {e:#}");
        }
    }
}

// ----- shared pictures -----

/// Aborts tasks; the lock they were taken from is released by now.
fn abort_all(tasks: impl IntoIterator<Item = tauri::async_runtime::JoinHandle<()>>) {
    for t in tasks {
        t.abort();
    }
}

/// Counts a request being answered; the count goes down when the task ends,
/// however it ends.
struct Answering(Arc<Active>);

impl Drop for Answering {
    fn drop(&mut self) {
        self.0.image.lock().unwrap().answer_done();
    }
}

impl Core {
    /// Pictures may be sent now: the right mode, the current session and the
    /// permission.
    fn image_may_send(&self, a: &Arc<Active>) -> bool {
        filesclip::current_mode() != filesclip::Mode::ReceiveOnly
            && self.is_current(a)
            && a.granted().clipboard
            // A peer that knows the messages for copied files skips those it
            // does not know; an older one would end the connection.
            && a.files_clip.load(Ordering::Relaxed)
    }

    /// Something else was copied here (on the clipboard thread, so nothing
    /// slow): a picture we announced is gone from the clipboard and one of the
    /// peer's still coming is older.
    fn image_local_change(&self, a: &Arc<Active>) {
        if filesclip::current_mode() != filesclip::Mode::Both || !self.is_current(a) {
            return;
        }
        let old = a.image.lock().unwrap().local_change();
        abort_all(old);
    }

    /// Tell the user that the picture copied here is too big to share (once
    /// per copy).
    fn image_too_big(&self, a: &Arc<Active>) {
        if self.image_may_send(a) && a.image.lock().unwrap().tell_too_big(Instant::now()) {
            self.emit("image-clip-too-big", ());
        }
    }

    /// Encode and announce the pictures copied here, one at a time, until
    /// none waits.
    async fn image_encode(&self, a: &Arc<Active>) {
        loop {
            // A copy made in two steps settles first (see `SETTLE`).
            tokio::time::sleep(imageclip::SETTLE).await;
            let next = a.image.lock().unwrap().next_copied();
            let Some((seq, picture)) = next else { return };
            self.image_announce(a, seq, picture).await;
        }
    }

    /// The user copied a picture here: encode it and tell the peer.
    async fn image_announce(
        &self,
        a: &Arc<Active>,
        seq: u32,
        picture: peerdesk_clipboard::Picture,
    ) {
        if !self.image_may_send(a) {
            return;
        }
        let encoded = tauri::async_runtime::spawn_blocking(move || {
            picture.into_png(imageclip::limits()).map(|png| {
                let print = imageclip::fingerprint(&png.bytes);
                (png, print)
            })
        })
        .await;
        let (png, print) = match encoded {
            Ok(Ok(done)) => done,
            Ok(Err(peerdesk_clipboard::PictureError::TooBig)) => return self.image_too_big(a),
            Ok(Err(peerdesk_clipboard::PictureError::Invalid(why))) => {
                return tracing::debug!("copied picture not shared: {why}");
            }
            Err(_) => return,
        };
        let Ok(len) = u32::try_from(png.bytes.len()) else {
            return;
        };
        {
            let mut s = a.image.lock().unwrap();
            if !s.may_announce(seq, print) || !self.image_may_send(a) {
                return;
            }
            s.last = Some(print);
            s.outgoing = Some(Outgoing {
                seq,
                png: Arc::new(png.bytes),
            });
        }
        tracing::info!(
            "announced a copied picture (number {seq}, {}x{}, {len} bytes)",
            png.width,
            png.height
        );
        let msg = ControlMessage::ClipboardImage {
            seq,
            width: png.width,
            height: png.height,
            len,
        };
        if let Err(e) = a.session.send(&msg).await {
            tracing::debug!("announcing a copied picture: {e:#}");
        }
    }

    /// The peer announced a picture (in the session loop: starts the fetch
    /// and returns).
    fn image_announced(self: &Arc<Self>, a: &Arc<Active>, seq: u32, w: u32, h: u32, len: u32) {
        if !a.granted().clipboard || filesclip::current_mode() == filesclip::Mode::SendOnly {
            return;
        }
        if let Err(why) = imageclip::check_announcement(w, h, len) {
            tracing::warn!("ignored the peer's copied picture: {why}");
            return;
        }
        let (n, old) = a.image.lock().unwrap().begin_fetch();
        abort_all(old);
        let (me, active) = (self.clone(), a.clone());
        let task = tauri::async_runtime::spawn(async move {
            if let Err(e) = me.image_fetch(&active, seq, n, (w, h), len).await {
                tracing::warn!("the peer's picture was not taken: {e:#}");
            }
        });
        a.image.lock().unwrap().set_fetch(n, task);
    }

    /// Fetch the announced picture, re-encode it ourselves and queue it for
    /// the clipboard thread.
    async fn image_fetch(
        &self,
        a: &Arc<Active>,
        seq: u32,
        n: u64,
        size: (u32, u32),
        len: u32,
    ) -> Result<()> {
        let ask = peerdesk_proto::SideRequest::ClipboardImage { seq };
        let fetched = tokio::time::timeout(
            imageclip::fetch_timeout(len),
            a.session.request(&ask, len as usize),
        )
        .await;
        // Not given, or too slow: an everyday thing (the peer copied something
        // else meanwhile, say), unlike a picture that came and is wrong.
        let bytes = match fetched {
            Ok(Ok(bytes)) => bytes,
            Ok(Err(e)) => {
                tracing::info!("the peer's picture did not come: {e:#}");
                return Ok(());
            }
            Err(_) => {
                tracing::info!("the peer's picture took too long");
                return Ok(());
            }
        };
        anyhow::ensure!(
            bytes.len() == len as usize,
            "the picture is not as long as announced"
        );
        // One picture is unpacked at a time. The turn belongs to the work
        // itself, not to this task (which a newer announcement aborts while
        // the work goes on): a peer that announces in a flood cannot make us
        // unpack many at once.
        let turn = a.image_turn.clone().lock_owned().await;
        if a.image.lock().unwrap().incoming != n {
            return Ok(());
        }
        // The peer's bytes never reach other programs: only our own encoding
        // of the pixels does.
        let (png, pixels, print) = tauri::async_runtime::spawn_blocking(move || {
            let _turn = turn;
            let pixels = peerdesk_clipboard::decode_png(&bytes, imageclip::limits())
                .map_err(|e| anyhow!("the picture cannot be read: {e:?}"))?;
            anyhow::ensure!(
                (pixels.width, pixels.height) == size,
                "the picture is not the size announced"
            );
            let png = peerdesk_clipboard::encode_png(&pixels, imageclip::local_limits())
                .map_err(|e| anyhow!("the picture cannot be encoded: {e:?}"))?;
            let print = imageclip::fingerprint(&png.bytes);
            Ok((png.bytes, pixels, print))
        })
        .await??;
        {
            let mut s = a.image.lock().unwrap();
            if !s.may_put(n, print) || !self.is_current(a) || !a.granted().clipboard {
                return Ok(());
            }
            s.last = Some(print);
        }
        // Their picture takes our clipboard: our files are no longer on it
        // (as when the peer's files arrive).
        let gone = {
            let mut c = a.clip.lock().unwrap();
            c.ours = None;
            c.last_seq = c.last_seq.wrapping_add(1);
            c.set_theirs(None)
        };
        remove_cache(gone);
        self.clip_job(
            a,
            Job::Picture {
                number: n,
                png,
                pixels,
            },
        );
        Ok(())
    }

    /// Everything about pictures is over: a permission went away or the
    /// session ended.
    fn image_stop(&self, a: &Active) {
        let tasks = a.image.lock().unwrap().stop();
        abort_all(tasks);
    }

    /// Answer the peer's requests for our picture, all session long. Holds
    /// the session only weakly: it must not keep it alive.
    fn spawn_image_server(self: &Arc<Self>, a: &Arc<Active>) {
        let session = a.session.clone();
        let active = Arc::downgrade(a);
        tauri::async_runtime::spawn(async move {
            while let Some(request) = session.accept_request().await {
                match active.upgrade() {
                    Some(a) => image_serve(&a, request),
                    None => request.refuse(),
                }
            }
        });
    }
}

/// One request for the bytes of our picture: answered in a task of its own,
/// or refused.
fn image_serve(a: &Arc<Active>, request: peerdesk_net::IncomingRequest) {
    let peerdesk_proto::SideRequest::ClipboardImage { seq } = request.request;
    let mut s = a.image.lock().unwrap();
    let png = (a.granted().clipboard && filesclip::current_mode() != filesclip::Mode::ReceiveOnly)
        .then(|| s.may_answer(seq))
        .flatten();
    let Some(png) = png else {
        drop(s);
        request.refuse();
        return;
    };
    // Counted before the task runs, and spawned under the lock so a stop
    // cannot slip in between.
    let guard = Answering(a.clone());
    let wait = imageclip::fetch_timeout(u32::try_from(png.len()).unwrap_or(u32::MAX));
    let task = tauri::async_runtime::spawn(async move {
        let _guard = guard;
        match tokio::time::timeout(wait, request.answer(&png)).await {
            Ok(Ok(())) => {}
            Ok(Err(e)) => tracing::debug!("answering the request for a picture: {e:#}"),
            Err(_) => tracing::debug!("the request for a picture took too long"),
        }
    });
    s.answer_started(task);
}

/// A fresh folder for the files of one paste.
fn paste_folder(seq: u32) -> PathBuf {
    let stamp = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    paste_dir().join(format!("{seq}-{stamp:x}"))
}

/// Remove a paste folder in the background (a paste may still be reading
/// from it: then the next cleanup gets it).
fn remove_cache(folder: Option<PathBuf>) {
    if let Some(folder) = folder
        && !HANDED_OUT.lock().unwrap().contains(&folder)
    {
        tauri::async_runtime::spawn_blocking(move || remove_folder(&folder));
    }
}

impl Active {
    fn new(
        session: Arc<Session>,
        role: Role,
        node: Arc<Node>,
        downloads: PathBuf,
        requested: Permissions,
        can_reverse: bool,
        limited: bool,
    ) -> Self {
        // Which one is shared is known once sharing starts; until then, input
        // must not reach a monitor the viewer may not see.
        let monitor = if limited { NO_MONITOR } else { 0 };
        Self {
            session,
            role,
            node,
            downloads,
            screen: Mutex::new(None),
            monitor: Arc::new(std::sync::atomic::AtomicU32::new(monitor)),
            request: Mutex::new(None),
            #[cfg(windows)]
            input: Mutex::new(None),
            #[cfg(windows)]
            local_input: Mutex::new(None),
            wallpaper: Mutex::new(false),
            full_access: AtomicBool::new(false),
            helper_done: Mutex::new(false),
            sending: AtomicBool::new(false),
            view_window: AtomicIsize::new(0),
            left_view: AtomicBool::new(false),
            view: Mutex::new(ViewState::default()),
            #[cfg(windows)]
            key_grab: Mutex::new(None),
            view_tasks: Mutex::new(Vec::new()),
            outgoing: Mutex::new(HashMap::new()),
            incoming: Mutex::new(HashMap::new()),
            pasting: Mutex::new(HashSet::new()),
            downloading: Mutex::new(HashMap::new()),
            next_offer: AtomicU64::new(0),
            clipboard: Mutex::new(ClipboardState::default()),
            text_gate: tokio::sync::Mutex::new(()),
            chat: Mutex::new(Chat::default()),
            requested,
            history: AtomicU64::new(0),
            can_reverse,
            knows_cursor: AtomicBool::new(false),
            reverse_asked: AtomicBool::new(false),
            reverse_seq: AtomicU64::new(0),
            reverse_refused: Mutex::new((0, None)),
            over: AtomicBool::new(false),
            #[cfg(windows)]
            awake: Mutex::new(None),
            unattended: false,
            clip: Mutex::new(ClipState::default()),
            files_clip: AtomicBool::new(false),
            folders_clip: AtomicBool::new(false),
            knows_recording: AtomicBool::new(false),
            image: Mutex::new(ImageState::default()),
            image_turn: Arc::new(tokio::sync::Mutex::new(())),
            recording: Mutex::new(Recording::default()),
            next_recording: std::sync::atomic::AtomicU32::new(0),
            shot: Mutex::new(Shot::default()),
            peer_recording: Mutex::new(PeerRecording::default()),
        }
    }

    /// What the viewer may do on this side of the session; nothing once this
    /// side is over. The permissions live in the session, which goes on after
    /// the sides were swapped: from then on they say what the *other* side may
    /// do here, and a message or task left over from before must not act on
    /// them. `over` is set before they change (see `Core::swap_sides`), and
    /// read here after them, so what is returned never mixes the two.
    fn granted(&self) -> Permissions {
        let granted = self.session.granted();
        if self.over.load(Ordering::SeqCst) {
            Permissions::default()
        } else {
            granted
        }
    }

    /// Viewer: the person said no to swapping sides (or never answered).
    fn swap_refused(&self) {
        let mut refused = self.reverse_refused.lock().unwrap();
        *refused = (refused.0 + 1, Some(Instant::now()));
    }

    /// Viewer: whether another request to swap sides is shown to the person.
    fn may_ask_to_swap(&self) -> bool {
        let (count, last) = *self.reverse_refused.lock().unwrap();
        count < REVERSE_DECLINES && last.is_none_or(|at| at.elapsed() >= REVERSE_GAP)
    }

    fn info(&self) -> SessionInfo {
        SessionInfo {
            role: self.role,
            peer: self.session.peer().to_string(),
            peer_name: self.session.peer_name().map(str::to_string),
            granted: self.granted(),
            requested: self.requested,
            can_reverse: self.can_reverse && self.role == Role::Host,
            monitor: (self.role == Role::Host)
                .then(|| monitor_place(self.monitor.load(Ordering::Relaxed) as usize))
                .flatten(),
        }
    }

    /// Viewer: mouse and keyboard are meant for the other side's screen now.
    fn view_in_use(&self) -> bool {
        #[cfg(windows)]
        {
            let w = self.view_window.load(Ordering::Relaxed);
            w == 0 || peerdesk_input::window_takes_input(w)
        }
        #[cfg(not(windows))]
        true
    }

    /// The key just typed was not for us: the next one goes where it should.
    fn hand_keyboard_over(&self) {
        #[cfg(windows)]
        {
            let w = self.view_window.load(Ordering::Relaxed);
            if w != 0 {
                peerdesk_input::hand_keyboard_over(w);
            }
        }
    }

    #[cfg(windows)]
    fn apply_input(&self, ev: InputEvent) {
        // Only the shared side ever applies remote input.
        if self.role != Role::Host {
            return;
        }
        let mut guard = self.input.lock().unwrap();
        // Asked under the lock: taking control away drops the injector under
        // it, and a key pressed into a new one after that would stay down.
        if !self.granted().control {
            return;
        }
        let monitor = self.monitor.load(Ordering::Relaxed);
        if monitor == NO_MONITOR {
            guard.take(); // releases what is still held
            return;
        }
        let monitor = monitor as usize;
        // The screen host moved to another monitor: input follows.
        if guard.as_ref().is_some_and(|i| i.index() != monitor) {
            guard.take();
        }
        if guard.is_none() {
            match peerdesk_input::Injector::new(monitor) {
                Ok(i) => *guard = Some(i),
                Err(e) => return tracing::warn!("remote input unavailable: {e:#}"),
            }
        }
        let injector = guard.as_mut().expect("set above");
        injector.set_reach_own_windows(self.full_access.load(Ordering::Relaxed));
        if let Err(e) = injector.apply(ev) {
            tracing::debug!("input: {e:#}");
        }
    }

    #[cfg(not(windows))]
    fn apply_input(&self, _ev: InputEvent) {}

    /// Input goes the ordinary way again; the helper ends.
    fn stop_admin_helper(&self) {
        let mut done = self.helper_done.lock().unwrap();
        *done = true;
        #[cfg(windows)]
        peerdesk_input::set_relay(None);
    }

    fn shutdown(&self) {
        self.screen.lock().unwrap().take();
        #[cfg(windows)]
        self.input.lock().unwrap().take();
        if self.role == Role::Host {
            // After the injector: it lets go of what it holds through it.
            self.stop_admin_helper();
        }
        #[cfg(windows)]
        self.local_input.lock().unwrap().take();
        #[cfg(windows)]
        self.key_grab.lock().unwrap().take();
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
fn exclude_from_capture(w: &WebviewWindow, hide: bool) {
    set_capture(
        w,
        if hide {
            Capture::Hidden
        } else {
            Capture::Normal
        },
    );
}

/// What programs that capture this screen get of a window.
enum Capture {
    Normal,
    /// What is behind it.
    Hidden,
    /// A black window.
    Black,
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn set_capture(w: &WebviewWindow, how: Capture) {
    use windows::Win32::{
        Foundation::HWND,
        UI::WindowsAndMessaging::{
            SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE, WDA_MONITOR, WDA_NONE,
        },
    };
    let Ok(hwnd) = w.hwnd() else { return };
    let affinity = match how {
        Capture::Normal => WDA_NONE,
        Capture::Hidden => WDA_EXCLUDEFROMCAPTURE,
        Capture::Black => WDA_MONITOR,
    };
    // SAFETY: a live top-level window handle owned by this process.
    if let Err(e) = unsafe { SetWindowDisplayAffinity(HWND(hwnd.0), affinity) } {
        tracing::warn!("window capture exclusion: {e}");
    }
}

#[cfg(not(windows))]
fn set_capture(_w: &WebviewWindow, _how: Capture) {}

/// Bring a minimized window back without making it the active one: keys
/// typed here, or sent by the viewer, keep going where they went.
#[cfg(windows)]
#[allow(unsafe_code)]
fn show_without_focus(w: &WebviewWindow) {
    use windows::Win32::{
        Foundation::HWND,
        UI::WindowsAndMessaging::{SW_SHOWNOACTIVATE, ShowWindow},
    };
    let Ok(hwnd) = w.hwnd() else { return };
    // SAFETY: a live top-level window handle owned by this process.
    let _ = unsafe { ShowWindow(HWND(hwnd.0), SW_SHOWNOACTIVATE) };
}

#[cfg(not(windows))]
fn show_without_focus(w: &WebviewWindow) {
    let _ = w.unminimize();
}

/// Decode the host's audio datagrams and play them.
async fn play_audio(a: Arc<Active>) {
    let Ok(mut receiver) = AudioReceiver::new() else {
        return;
    };
    // Without an output device the sound can still be recorded.
    #[cfg(windows)]
    let playback = peerdesk_audio::Playback::start()
        .inspect_err(|_| tracing::warn!("no audio output device"))
        .ok();
    let mut pcm = Vec::new();
    while let Some(d) = a.session.recv_datagram().await {
        pcm.clear();
        if let Some(h) = receiver.on_datagram(&d, &mut pcm) {
            #[cfg(windows)]
            if let Some(p) = &playback {
                p.push(&pcm);
            }
            if let Recording::On(_, rec) = &*a.recording.lock().unwrap() {
                rec.audio(&pcm, h.captured_unix_us);
            }
        }
    }
}

/// Monitor `index` (as in [`ScreenRequest::monitor`]) the way people count.
fn monitor_place(index: usize) -> Option<MonitorPlace> {
    #[cfg(windows)]
    {
        let primary: Vec<bool> = peerdesk_input::monitors().iter().map(|m| m.1).collect();
        place_among(&primary, index)
    }
    #[cfg(not(windows))]
    {
        let _ = index;
        None
    }
}

/// `primary`: for each monitor in order, whether it is the main one. The
/// viewer counts the same way (`fillMonitors` in app/src/main.ts).
#[cfg_attr(not(windows), allow(dead_code))]
fn place_among(primary: &[bool], index: usize) -> Option<MonitorPlace> {
    let count = primary.len();
    let number = if index == 0 || *primary.get(index - 1)? {
        1
    } else {
        2 + primary[..index - 1].iter().filter(|p| !**p).count()
    };
    (count > 0).then_some(MonitorPlace { number, count })
}

/// The person at this computer is using the mouse (remote input paused).
fn local_priority() -> bool {
    #[cfg(windows)]
    return peerdesk_input::local_input_active();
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

/// Host: tells the viewer when its keys stop or start working, but not about
/// a window that is in front for a moment only (a click on the bar).
#[cfg(windows)]
#[derive(Default)]
struct BlockWatch {
    ticks: u32,
    seen: Option<BlockedBy>,
    told: Option<BlockedBy>,
}

#[cfg(windows)]
impl BlockWatch {
    /// Look every this many calls.
    const EVERY: u32 = 10;

    /// What to tell the viewer now, if anything: a state seen twice in a row.
    fn changed(&mut self, look: impl FnOnce() -> Option<BlockedBy>) -> Option<Option<BlockedBy>> {
        self.ticks += 1;
        if !self.ticks.is_multiple_of(Self::EVERY) {
            return None;
        }
        let now = look();
        let steady = now == self.seen;
        self.seen = now;
        (steady && now != self.told).then(|| {
            self.told = now;
            now
        })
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

/// How many requests from devices that are not on the device list may wait
/// at once. Known devices do not count, so strangers cannot lock them out.
const MAX_WAITING_STRANGERS: usize = 8;

/// A request waiting for an answer.
struct Waiting {
    id: u64,
    peer: String,
    known: bool,
}

enum Admission {
    /// May wait; `replaces` is that device's older request, which goes.
    Admit { replaces: Option<u64> },
    /// Too many strangers are waiting.
    Refuse,
}

/// May a request from `peer` join those already waiting?
fn admit(waiting: &[Waiting], peer: &str, known: bool) -> Admission {
    // One request per device: a new one replaces the old one, so an honest
    // cancel-and-retry is never answered with an error (and the count of
    // waiting requests does not grow).
    if let Some(old) = waiting.iter().find(|w| w.peer == peer) {
        return Admission::Admit {
            replaces: Some(old.id),
        };
    }
    if !known && waiting.iter().filter(|w| !w.known).count() >= MAX_WAITING_STRANGERS {
        return Admission::Refuse;
    }
    Admission::Admit { replaces: None }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn waiting(n: u64, known: bool) -> Vec<Waiting> {
        (0..n)
            .map(|i| Waiting {
                id: i,
                peer: format!("peer{i}"),
                known,
            })
            .collect()
    }

    #[test]
    fn strangers_share_eight_places() {
        let full = waiting(MAX_WAITING_STRANGERS as u64, false);
        assert!(matches!(
            admit(&full[..7], "new", false),
            Admission::Admit { replaces: None }
        ));
        assert!(matches!(admit(&full, "new", false), Admission::Refuse));
    }

    #[test]
    fn known_devices_are_never_refused_for_the_cap() {
        let full = waiting(20, false);
        assert!(matches!(
            admit(&full, "friend", true),
            Admission::Admit { replaces: None }
        ));
        // And known devices waiting do not use up the strangers' places.
        let mut mixed = waiting(7, false);
        mixed.extend((100..120).map(|i| Waiting {
            id: i,
            peer: format!("k{i}"),
            known: true,
        }));
        assert!(matches!(
            admit(&mixed, "new", false),
            Admission::Admit { replaces: None }
        ));
    }

    #[test]
    fn same_device_replaces_its_request_even_when_full() {
        let full = waiting(MAX_WAITING_STRANGERS as u64, false);
        assert!(matches!(
            admit(&full, "peer3", false),
            Admission::Admit { replaces: Some(3) }
        ));
    }

    fn offer(files: &[(&str, u64)], total: u64) -> FileOffer {
        FileOffer {
            id: 7,
            root: [0; 32],
            files: files
                .iter()
                .map(|(name, size)| FileEntry {
                    name: (*name).into(),
                    size: *size,
                })
                .collect(),
            total_bytes: total,
        }
    }

    #[test]
    fn offers_nobody_confirms_leave_room_on_the_disk() {
        assert!(leaves_room(0, KEEP_FREE));
        assert!(leaves_room(1 << 30, KEEP_FREE + (1 << 30)));
        assert!(!leaves_room((1 << 30) + 1, KEEP_FREE + (1 << 30)));
        assert!(!leaves_room(u64::MAX, u64::MAX));
        // A folder that is not there yet: the disk it will be on.
        #[cfg(windows)]
        assert!(free_space(&std::env::temp_dir().join("not/there/yet")).is_some());
    }

    #[test]
    fn offers_are_checked_before_they_wait() {
        assert!(check_offer(&offer(&[("a.txt", 3), ("d/b.txt", 4)], 7), 0, false).is_ok());
        assert!(check_offer(&offer(&[("a.txt", 3)], 3), MAX_WAITING_OFFERS - 1, false).is_ok());
        // Full, or the id is already waiting.
        assert!(check_offer(&offer(&[("a.txt", 3)], 3), MAX_WAITING_OFFERS, false).is_err());
        assert!(check_offer(&offer(&[("a.txt", 3)], 3), 0, true).is_err());
        // Nothing offered, or the total is not the sum.
        assert!(check_offer(&offer(&[], 0), 0, false).is_err());
        assert!(check_offer(&offer(&[("a.txt", 3)], 4), 0, false).is_err());
        // Sizes that overflow must not wrap around to the stated total.
        let big = offer(&[("a", u64::MAX), ("b", 2)], 1);
        assert!(check_offer(&big, 0, false).is_err());
        // Names we would not save.
        assert!(check_offer(&offer(&[("../x", 1)], 1), 0, false).is_err());
        assert!(check_offer(&offer(&[("a\u{202E}b.exe", 1)], 1), 0, false).is_err());
    }

    #[test]
    fn monitors_are_counted_from_the_main_one() {
        let number = |list: &[bool], i| place_among(list, i).map(|p| p.number);
        // Windows may list the main monitor anywhere.
        let list = [false, true, false];
        assert_eq!(number(&list, 0), Some(1));
        assert_eq!(number(&list, 2), Some(1));
        assert_eq!(number(&list, 1), Some(2));
        assert_eq!(number(&list, 3), Some(3));
        assert_eq!(number(&list, 4), None);
        assert_eq!(number(&[], 0), None);
        assert_eq!(place_among(&list, 1).unwrap().count, 3);
    }

    #[cfg(windows)]
    #[test]
    fn a_blocked_keyboard_is_told_once_and_not_for_a_moment() {
        let mut w = BlockWatch::default();
        let mut look = |by| {
            for _ in 1..BlockWatch::EVERY {
                assert_eq!(w.changed(|| unreachable!()), None);
            }
            w.changed(|| by)
        };
        let bar = Some(BlockedBy::PeerDesk);
        assert_eq!(look(None), None);
        // A click on the bar: over by the next look.
        assert_eq!(look(bar), None);
        assert_eq!(look(None), None);
        assert_eq!(look(bar), None);
        assert_eq!(look(bar), Some(bar));
        assert_eq!(look(bar), None);
        assert_eq!(look(None), None);
        assert_eq!(look(None), Some(None));
    }

    #[test]
    fn chat_drops_a_flood_and_keeps_the_latest() {
        let mut chat = Chat::default();
        let start = Instant::now();
        let shown = (0..30)
            .filter(|_| chat.received("selam", start).is_some())
            .count();
        assert_eq!(shown, CHAT_BURST);
        // A while later the peer may write again.
        assert!(chat.received("selam", start + CHAT_BURST_WINDOW).is_some());
        // Nothing left to show: not shown.
        assert!(
            chat.received(" \u{202E} ", start + CHAT_BURST_WINDOW)
                .is_none()
        );
        for i in 0..CHAT_KEEP {
            chat.sent(i.to_string());
        }
        assert_eq!(chat.log.len(), CHAT_KEEP);
        assert!(chat.log.iter().all(|m| m.mine));
        // Ids keep counting after old messages drop off.
        let ids: Vec<u64> = chat.log.iter().map(|m| m.id).collect();
        assert!(ids.windows(2).all(|w| w[1] == w[0] + 1));
        assert_eq!(ids[0], (CHAT_BURST + 1) as u64);
        assert_eq!(chat.log.back().unwrap().text, (CHAT_KEEP - 1).to_string());
    }
}
