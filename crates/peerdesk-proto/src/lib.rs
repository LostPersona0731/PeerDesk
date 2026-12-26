//! PeerDesk wire protocol.
//!
//! All control messages are encoded with `postcard` and sent length-prefixed
//! over the control bi-stream. Video frames travel on their own uni-streams
//! (see `peerdesk-net`), and file transfers use `iroh-blobs`.

use serde::{Deserialize, Serialize};

/// ALPN of the public "doorbell" endpoint (the user's ID). Relay-only: the
/// connection request, allow-list check and approval happen here, so nobody
/// learns our IP address before the user accepts.
pub const ALPN: &[u8] = b"peerdesk/2";

/// ALPN of the session endpoint (ephemeral key, direct P2P allowed). Its
/// address is only handed out in [`SessionTicket`] after approval.
pub const SESSION_ALPN: &[u8] = b"peerdesk-session/2";

/// Most files one clipboard announcement may list.
pub const MAX_CLIP_FILES: usize = 500;

/// Largest encoded [`ControlMessage::ClipboardFiles`] a side sends (a control
/// frame holds 64 KiB; this leaves room).
pub const MAX_CLIP_MESSAGE: usize = 48 * 1024;

/// Largest picture a side sends or takes from the clipboard, as PNG bytes.
pub const MAX_CLIP_IMAGE: usize = 20 * 1024 * 1024;

/// Most pixels (width times height) a clipboard picture may have.
pub const MAX_CLIP_IMAGE_PIXELS: u64 = 40_000_000;

/// Longest side, in pixels, of a clipboard picture.
pub const MAX_CLIP_IMAGE_SIDE: u32 = 16_384;

/// Largest encoded [`SideRequest`] a side accepts.
pub const MAX_SIDE_REQUEST: usize = 64;

/// Bumped on every incompatible change to [`ControlMessage`].
pub const PROTOCOL_VERSION: u16 = 9;

/// Reasons in [`ControlMessage::ScreenStopped`]: codes, so the viewer can
/// show them in its own language. Older hosts send an English sentence,
/// which the viewer shows as it is.
pub mod stop_reason {
    /// The viewer may not see the screen.
    pub const NOT_PERMITTED: &str = "not_permitted";
    /// Screen capture or the encoder did not start.
    pub const START_FAILED: &str = "start_failed";
    /// Capture or encoding broke off.
    pub const FAILED: &str = "failed";
    /// The only monitor the viewer may see is not connected now; the picture
    /// comes back with it.
    pub const MONITOR_AWAY: &str = "monitor_away";
}

/// What the connecting peer is allowed to do. Granted by the host on approval.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Permissions {
    pub view: bool,
    pub control: bool,
    pub file_transfer: bool,
    pub clipboard: bool,
    /// Hear the host's system audio while viewing.
    pub audio: bool,
}

impl Permissions {
    pub const VIEW_ONLY: Self = Self {
        view: true,
        control: false,
        file_transfer: false,
        clipboard: false,
        audio: false,
    };

    pub const FULL: Self = Self {
        view: true,
        control: true,
        file_transfer: true,
        clipboard: true,
        audio: true,
    };
}

/// Messages exchanged on the control stream.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ControlMessage {
    /// First message from the connecting side.
    Hello {
        protocol_version: u16,
        app_version: String,
        requested: Permissions,
        /// The requester's device name; `None` when it keeps it hidden.
        /// Untrusted: shown to the host user only after [`clean_name`].
        /// (Same place and type as the old password field, so an old peer's
        /// hello still decodes and gets a clean "incompatible version".)
        name: Option<String>,
    },
    /// Host's answer after the approval dialog. The session continues on a
    /// new connection to `ticket.addr`.
    Accepted {
        granted: Permissions,
        ticket: SessionTicket,
        /// The host's device name; `None` when it keeps it hidden.
        name: Option<String>,
    },
    /// First message on the session endpoint.
    Join {
        token: [u8; 32],
        /// Joiner's session endpoint address (postcard `EndpointAddr`).
        addr: Vec<u8>,
    },
    /// Host confirmed the ticket; the control stream continues.
    Joined,
    Rejected {
        reason: RejectReason,
    },
    Ping {
        nonce: u64,
    },
    Pong {
        nonce: u64,
    },
    /// A chat message, either way. Untrusted: shown only after [`clean_chat`].
    Text(String),

    /// Sender offers files. The receiver fetches `root` (an iroh-blobs collection)
    /// from the sender after accepting.
    FileOffer(FileOffer),
    /// Receiver accepted the offer and starts downloading.
    FileAccept {
        id: u64,
    },
    /// Receiver declined, or either side cancelled.
    FileCancel {
        id: u64,
    },
    /// Receiver finished and verified everything.
    FileDone {
        id: u64,
    },

    /// Viewer asks the host to start sharing its screen.
    StartScreen(ScreenRequest),
    /// Viewer no longer wants the screen.
    StopScreen,
    /// Host started (or reconfigured) the stream.
    ScreenStarted(ScreenInfo),
    /// Host stopped the stream (error, permission, monitor gone...); the
    /// reason is one of [`stop_reason`].
    ScreenStopped {
        reason: String,
    },
    /// Viewer needs a keyframe (joined late or decoder error).
    RequestKeyframe,
    /// Viewer received frame `seq`. Drives the host's in-flight limit.
    FrameAck {
        seq: u64,
    },
    /// Remote mouse / keyboard input. Requires the `control` permission.
    Input(InputEvent),
    /// Host resource usage and stream state, once per second while streaming.
    HostStats(HostStats),
    /// Clipboard text changed on the sender. Requires the `clipboard` permission.
    Clipboard(String),
    /// Host changed what the viewer may do during the session (never more
    /// than the viewer asked for). `view` stays granted.
    PermissionsChanged(Permissions),
    /// Viewer without the `control` permission: where its mouse is on the
    /// shared monitor (`0.0..=1.0`), so the host sees what it points at.
    /// `visible: false` when the mouse left the remote screen.
    ViewerPointer {
        x: f32,
        y: f32,
        visible: bool,
    },
    /// Host: the person at the shared computer is using its mouse. Remote
    /// input pauses until the mouse has been still for a moment.
    HostBusy(bool),
    /// Host: let us swap sides, so that the host watches the viewer instead.
    /// Only sent to a viewer that knows it (see [`can_reverse`]).
    ReverseRequest,
    /// The viewer's answer: what the host may do on the viewer's computer, or
    /// `None` when declined. From here on the roles are swapped.
    ReverseAnswer(Option<Permissions>),
    /// Host: its mouse pointer looks like this now. The viewer gives its own
    /// pointer that shape while it controls the mouse. Only sent to a viewer
    /// that knows it (see [`knows_cursor`]).
    Cursor(CursorShape),
    /// Host: the viewer's keys do nothing here right now, and why; `None`
    /// when they work again. Only sent to a viewer that knows it (as
    /// [`Self::Cursor`]).
    InputBlocked(Option<BlockedBy>),
    /// The sender copied or cut files: their names and sizes, numbered by the
    /// sender (`seq`, only the latest counts). Only sent to a peer that knows
    /// it, like the three after it (see [`knows_file_clipboard`]). Requires the
    /// `clipboard` permission alone. Content only travels once somebody pastes.
    /// An empty list takes the announcement back. Must fit one control frame:
    /// at most [`MAX_CLIP_FILES`] files and [`MAX_CLIP_MESSAGE`] encoded bytes.
    /// A name that ends in '/' (size 0) is a folder with nothing in it: only
    /// for a peer that knows it (see [`knows_empty_folders`]), and never part of
    /// the offer.
    ClipboardFiles {
        seq: u32,
        cut: bool,
        files: Vec<FileEntry>,
    },
    /// Somebody pasted the receiver's announcement `seq`: please offer its files.
    ClipboardFetch {
        seq: u32,
    },
    /// The answer to [`Self::ClipboardFetch`]: the offer for announcement `seq`
    /// (an ordinary offer, answered with the usual accept, cancel and done
    /// messages), or `None` when the files cannot be sent (any more).
    ClipboardOffer {
        seq: u32,
        offer: Option<FileOffer>,
    },
    /// A cut announcement `seq` was pasted on the other side: the originals
    /// may go.
    ClipboardPasted {
        seq: u32,
    },
    /// A picture is on the sender's clipboard: `len` bytes of PNG, `width` x
    /// `height` pixels. Only the newest `seq` counts. The receiver may ask for
    /// the bytes with [`SideRequest::ClipboardImage`]. Requires the `clipboard`
    /// permission.
    ClipboardImage {
        seq: u32,
        width: u32,
        height: u32,
        len: u32,
    },
    /// Host → viewer, a device with unattended access only: the addresses of
    /// my network cards, so that it can switch this computer on later (Wake
    /// on LAN). Empty = it no longer may: forget them.
    WakeInfo {
        macs: Vec<[u8; 6]>,
    },
    /// Viewer → host: may I record your screen? Nothing is recorded until a yes.
    RecordingRequest {
        /// Numbers the viewer's requests, so a late answer is not taken for
        /// the answer to another one.
        id: u32,
    },
    /// Host → viewer: the answer to a [`Self::RecordingRequest`]. A no after a
    /// yes takes it back: stop recording.
    RecordingAnswer {
        id: u32,
        allowed: bool,
    },
    /// Viewer → host: the recording ended, or the request is taken back.
    RecordingStopped {
        id: u32,
    },
    /// Viewer → host: may I take a screenshot? None is taken until a yes.
    /// Its ids are numbered together with the recording requests'.
    ScreenshotRequest {
        id: u32,
    },
    /// Host → viewer: the answer to a [`Self::ScreenshotRequest`]; a yes is
    /// good for one picture.
    ScreenshotAnswer {
        id: u32,
        allowed: bool,
    },
    /// Viewer → host: the request is taken back.
    ScreenshotDropped {
        id: u32,
    },
    /// Host → viewer: whether the window showing my screen must stay black in
    /// other programs' captures. It must until told otherwise.
    ProtectView(bool),
}

/// First thing on a side stream (a bidirectional stream opened after the
/// handshake): what the opener asks for. The answer is the raw bytes, then the
/// stream ends.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SideRequest {
    /// The PNG bytes announced by [`ControlMessage::ClipboardImage`] `seq`.
    ClipboardImage { seq: u32 },
}

impl SideRequest {
    pub fn encode(&self) -> Result<Vec<u8>, ProtoError> {
        Ok(postcard::to_stdvec(self)?)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, ProtoError> {
        Ok(postcard::from_bytes(bytes)?)
    }
}

/// What is in front on the host and keeps remote keys out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BlockedBy {
    /// One of PeerDesk's own windows: only the person there may use those.
    PeerDesk,
    /// A program running as administrator: Windows shields it.
    Elevated,
}

/// The standard mouse pointers of Windows; programs' own ones are `Arrow`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum CursorShape {
    #[default]
    Arrow,
    /// Over text.
    Text,
    /// Over something to click.
    Hand,
    Wait,
    /// Busy, but usable.
    Progress,
    Cross,
    NotAllowed,
    Help,
    Move,
    /// Resizing: up/down, left/right and the two diagonals.
    ResizeNs,
    ResizeWe,
    ResizeNwse,
    ResizeNesw,
}

/// Does PeerDesk `version` know [`ControlMessage::ReverseRequest`]? Older ones
/// would end the session over a message they cannot read. Asking first keeps
/// the protocol version, and with it connections to them.
pub fn can_reverse(version: &str) -> bool {
    at_least(version, (0, 9, 1))
}

/// Does PeerDesk `version` know [`ControlMessage::Cursor`] and
/// [`ControlMessage::InputBlocked`]? (As with [`can_reverse`].)
pub fn knows_cursor(version: &str) -> bool {
    at_least(version, (0, 9, 2))
}

/// What this build knows beyond the messages every protocol 9 peer knows: a
/// number that only grows. 1: the messages for copied files
/// ([`ControlMessage::ClipboardFiles`] and the three after it). 2: empty
/// folders among them. 3: the messages for recordings and screenshots
/// ([`ControlMessage::RecordingRequest`] to [`ControlMessage::ProtectView`]).
///
/// A release number cannot say this (as it does for [`can_reverse`]): a
/// build made before the release still carries the number of the last one,
/// which does not know them, and a release that came out meanwhile would
/// carry the number written here.
pub const FEATURES: u32 = 3;

/// The version a hello carries: the release, with [`FEATURES`] as a fourth
/// number. Older versions read the first three only.
pub fn hello_version(release: &str) -> String {
    format!("{release}.{FEATURES}")
}

/// The [`FEATURES`] of the peer that sent `version` in its hello; 0 for a
/// version that says nothing about it.
pub fn features(version: &str) -> u32 {
    version
        .split('.')
        .nth(3)
        .and_then(|n| n.parse().ok())
        .unwrap_or(0)
}

/// Does the peer that sent `version` in its hello know
/// [`ControlMessage::ClipboardFiles`] and the three messages after it? Only
/// the sharing side gets a hello; it says so with an empty
/// [`ControlMessage::ClipboardFiles`] when the connection begins, and the
/// viewer sends none of these before it got one.
pub fn knows_file_clipboard(version: &str) -> bool {
    features(version) >= 1
}

/// Does the peer that sent `version` in its hello take empty folders in a
/// [`ControlMessage::ClipboardFiles`]? An older one turns down all of it. The
/// sharing side says so with `cut` in the empty one it greets the viewer with,
/// which means nothing to an older viewer.
pub fn knows_empty_folders(version: &str) -> bool {
    features(version) >= 2
}

/// Does the peer that sent `version` in its hello know
/// [`ControlMessage::RecordingRequest`] and the six messages after it? An
/// older one passes them over without a word, so a question would never be
/// answered. The sharing side says so with the [`ControlMessage::ProtectView`]
/// it greets the viewer with; the viewer asks for nothing before it got one.
pub fn knows_recording(version: &str) -> bool {
    features(version) >= 3
}

fn at_least(version: &str, wanted: (u32, u32, u32)) -> bool {
    let mut parts = version.split('.').map(|p| p.parse::<u32>().unwrap_or(0));
    let mut next = || parts.next().unwrap_or(0);
    (next(), next(), next()) >= wanted
}

/// What the sharing side reports about itself.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct HostStats {
    /// PeerDesk process CPU, percent of the whole machine.
    pub cpu_percent: f32,
    /// PeerDesk process working set.
    pub memory_mb: u32,
    /// Current adaptive bitrate target.
    pub target_kbps: u32,
}

/// Where and how to continue after approval.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionTicket {
    /// Host's session endpoint address (postcard `EndpointAddr`).
    pub addr: Vec<u8>,
    /// Single-use secret proving the approval; expires quickly.
    pub token: [u8; 32],
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileOffer {
    pub id: u64,
    /// BLAKE3 hash of the collection (hash sequence) describing all files.
    pub root: [u8; 32],
    pub files: Vec<FileEntry>,
    pub total_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileEntry {
    /// Relative path with `/` separators, e.g. `photos/2026/a.jpg`.
    /// Untrusted: receivers must sanitize before writing to disk.
    pub name: String,
    pub size: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RejectReason {
    UserDeclined,
    /// Unused since passwords were removed; kept so the variant indexes (and
    /// `IncompatibleVersion` for old peers) stay the same.
    WrongPassword,
    PasswordRequired,
    InvalidTicket,
    NotTrusted,
    RateLimited,
    IncompatibleVersion,
    /// Restricted mode: the host only takes requests from devices it knows.
    NotAllowed,
}

/// Longest device name we show.
pub const MAX_NAME: usize = 40;

/// Make a device name from the network safe to show: no control or
/// direction-override characters, single spaces, at most [`MAX_NAME`] chars.
/// `None` when nothing is left.
pub fn clean_name(name: &str) -> Option<String> {
    let mut out = String::new();
    for c in name.chars() {
        // Zero-width and bidirectional override characters can make a name
        // read differently from what it is; with the fillers a name can look
        // empty, or like another one.
        let bad = c.is_control()
            || matches!(c,
                '\u{00AD}' | '\u{061C}' | '\u{115F}' | '\u{1160}' | '\u{180E}'
                | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{2064}'
                | '\u{2066}'..='\u{2069}' | '\u{3164}' | '\u{FEFF}' | '\u{FFA0}');
        let c = if bad || c.is_whitespace() { ' ' } else { c };
        if c == ' ' && (out.is_empty() || out.ends_with(' ')) {
            continue;
        }
        out.push(c);
    }
    let out: String = out.trim_end().chars().take(MAX_NAME).collect();
    let out = out.trim_end().to_string();
    (!out.is_empty()).then_some(out)
}

/// Most network cards in one [`ControlMessage::WakeInfo`] that count.
pub const MAX_WAKE_MACS: usize = 4;

/// Longest chat message we send or show, in characters.
pub const MAX_CHAT: usize = 2000;

/// Most line breaks kept in one chat message; later ones become spaces.
pub const MAX_CHAT_LINES: usize = 30;

/// Make a chat message from the network safe to show: no control characters
/// apart from line breaks (at most [`MAX_CHAT_LINES`]), no direction-override
/// or invisible characters that make text read differently from what it is,
/// at most [`MAX_CHAT`] chars, trimmed. `None` when nothing is left.
///
/// Zero-width joiners stay: emoji and some scripts need them.
pub fn clean_chat(text: &str) -> Option<String> {
    let mut breaks = 0;
    let out: String = text
        .chars()
        .filter_map(|c| match c {
            '\n' => {
                breaks += 1;
                Some(if breaks <= MAX_CHAT_LINES { '\n' } else { ' ' })
            }
            // Line and paragraph separators break lines too, uncounted.
            '\t' | '\u{2028}' | '\u{2029}' => Some(' '),
            '\u{061C}'
            | '\u{200B}'
            | '\u{200E}'
            | '\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}' => None,
            c if c.is_control() => None,
            c => Some(c),
        })
        .take(MAX_CHAT)
        .collect();
    let out = out.trim();
    (!out.is_empty()).then(|| out.to_string())
}

#[derive(Debug, thiserror::Error)]
pub enum ProtoError {
    #[error("encode/decode failed: {0}")]
    Codec(#[from] postcard::Error),
}

impl ControlMessage {
    pub fn encode(&self) -> Result<Vec<u8>, ProtoError> {
        Ok(postcard::to_stdvec(self)?)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, ProtoError> {
        Ok(postcard::from_bytes(bytes)?)
    }

    /// Which side may send this message once the session runs. Receivers
    /// drop the rest, so a modified peer cannot make a viewer share its
    /// screen or obey input, nor a viewer raise its own permissions.
    /// Deliberately exhaustive: every new message must be given a side.
    pub fn sent_by(&self) -> SentBy {
        match self {
            Self::Hello { .. }
            | Self::Accepted { .. }
            | Self::Join { .. }
            | Self::Joined
            | Self::Rejected { .. } => SentBy::Handshake,
            Self::StartScreen(_)
            | Self::StopScreen
            | Self::RequestKeyframe
            | Self::FrameAck { .. }
            | Self::Input(_)
            | Self::ViewerPointer { .. }
            | Self::ReverseAnswer(_)
            | Self::RecordingRequest { .. }
            | Self::RecordingStopped { .. }
            | Self::ScreenshotRequest { .. }
            | Self::ScreenshotDropped { .. } => SentBy::Viewer,
            Self::ScreenStarted(_)
            | Self::ScreenStopped { .. }
            | Self::HostStats(_)
            | Self::PermissionsChanged(_)
            | Self::HostBusy(_)
            | Self::Cursor(_)
            | Self::InputBlocked(_)
            | Self::ReverseRequest
            | Self::WakeInfo { .. }
            | Self::RecordingAnswer { .. }
            | Self::ScreenshotAnswer { .. }
            | Self::ProtectView(_) => SentBy::Host,
            Self::Ping { .. }
            | Self::Pong { .. }
            | Self::Text(_)
            | Self::FileOffer(_)
            | Self::FileAccept { .. }
            | Self::FileCancel { .. }
            | Self::FileDone { .. }
            | Self::Clipboard(_)
            | Self::ClipboardFiles { .. }
            | Self::ClipboardFetch { .. }
            | Self::ClipboardOffer { .. }
            | Self::ClipboardPasted { .. }
            | Self::ClipboardImage { .. } => SentBy::Either,
        }
    }
}

/// The side of a session allowed to send a [`ControlMessage`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SentBy {
    /// Doorbell and join handshake only; never valid inside a session.
    Handshake,
    /// The viewer: the side that asked to connect and watches.
    Viewer,
    /// The host: the side that approved and shares its screen.
    Host,
    /// Either side (files, clipboard, text, ping).
    Either,
}

impl SentBy {
    /// May the host send it? (Should a viewer act on it?)
    pub fn host_may_send(self) -> bool {
        matches!(self, Self::Host | Self::Either)
    }

    /// May the viewer send it? (Should a host act on it?)
    pub fn viewer_may_send(self) -> bool {
        matches!(self, Self::Viewer | Self::Either)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_cleaned() {
        assert_eq!(clean_name("  Ofis\t PC \n"), Some("Ofis PC".into()));
        assert_eq!(clean_name("\u{202E}gpj.exe"), Some("gpj.exe".into()));
        assert_eq!(clean_name(" \u{200B} "), None);
        assert_eq!(clean_name("\u{3164}\u{2060}\u{00AD}\u{061C}"), None);
        assert_eq!(clean_name("Ofis\u{3164}PC"), Some("Ofis PC".into()));
        assert_eq!(
            clean_name(&"ş".repeat(100)).unwrap().chars().count(),
            MAX_NAME
        );
    }

    #[test]
    fn chat_is_cleaned() {
        assert_eq!(
            clean_chat("  merhaba\r\n nasılsın?\t "),
            Some("merhaba\n nasılsın?".into())
        );
        assert_eq!(
            clean_chat("\u{202E}gpj.exe\u{1b}[2J"),
            Some("gpj.exe[2J".into())
        );
        assert_eq!(clean_chat(" \u{200B}\n\u{FEFF} "), None);
        // A family emoji is joined with zero-width joiners: it stays whole.
        assert_eq!(clean_chat("👨‍👩‍👧"), Some("👨‍👩‍👧".into()));
        assert_eq!(
            clean_chat(&"ş".repeat(5000)).unwrap().chars().count(),
            MAX_CHAT
        );
        let tall = clean_chat(&"a\n".repeat(100)).unwrap();
        assert_eq!(tall.matches('\n').count(), MAX_CHAT_LINES);
        assert_eq!(clean_chat("a\u{2028}b\u{2029}c"), Some("a b c".into()));
    }

    #[test]
    fn roundtrip() {
        let messages = [
            ControlMessage::Hello {
                protocol_version: PROTOCOL_VERSION,
                app_version: "0.1.0".into(),
                requested: Permissions::FULL,
                name: Some("Ofis PC".into()),
            },
            ControlMessage::Accepted {
                granted: Permissions::VIEW_ONLY,
                ticket: SessionTicket {
                    addr: vec![1, 2, 3],
                    token: [7; 32],
                },
                name: None,
            },
            ControlMessage::Join {
                token: [7; 32],
                addr: vec![4, 5],
            },
            ControlMessage::Joined,
            ControlMessage::Rejected {
                reason: RejectReason::NotTrusted,
            },
            ControlMessage::Ping { nonce: 42 },
            ControlMessage::Text("merhaba ğüşıöç".into()),
            ControlMessage::FileOffer(FileOffer {
                id: 7,
                root: [9; 32],
                files: vec![FileEntry {
                    name: "klasör/a.bin".into(),
                    size: 10_000_000_000,
                }],
                total_bytes: 10_000_000_000,
            }),
            ControlMessage::FileAccept { id: 7 },
            ControlMessage::ClipboardFiles {
                seq: 3,
                cut: true,
                files: vec![FileEntry {
                    name: "klasör/a.bin".into(),
                    size: 5,
                }],
            },
            ControlMessage::ClipboardFiles {
                seq: 4,
                cut: false,
                files: Vec::new(),
            },
            ControlMessage::ClipboardFetch { seq: 3 },
            ControlMessage::ClipboardOffer {
                seq: 3,
                offer: Some(FileOffer {
                    id: 8,
                    root: [1; 32],
                    files: vec![FileEntry {
                        name: "a.bin".into(),
                        size: 5,
                    }],
                    total_bytes: 5,
                }),
            },
            ControlMessage::ClipboardOffer {
                seq: 3,
                offer: None,
            },
            ControlMessage::ClipboardPasted { seq: 3 },
            ControlMessage::ClipboardImage {
                seq: 5,
                width: 1920,
                height: 1080,
                len: 123_456,
            },
            ControlMessage::Input(InputEvent::Key {
                scancode: 0x38,
                extended: true,
                down: true,
            }),
            ControlMessage::Input(InputEvent::MouseMove { x: 0.25, y: 1.0 }),
            ControlMessage::Cursor(CursorShape::ResizeNesw),
            ControlMessage::InputBlocked(Some(BlockedBy::Elevated)),
            ControlMessage::InputBlocked(None),
        ];
        for msg in messages {
            let bytes = msg.encode().unwrap();
            assert_eq!(ControlMessage::decode(&bytes).unwrap(), msg);
        }
    }

    /// A host must never start the viewer's screen share or drive its input.
    #[test]
    fn viewer_only_messages_are_not_taken_from_the_host() {
        for msg in [
            ControlMessage::StartScreen(ScreenRequest::default()),
            ControlMessage::StopScreen,
            ControlMessage::RequestKeyframe,
            ControlMessage::FrameAck { seq: 1 },
            ControlMessage::Input(InputEvent::MouseMove { x: 0.5, y: 0.5 }),
            ControlMessage::Input(InputEvent::Key {
                scancode: 0x5B,
                extended: true,
                down: true,
            }),
            ControlMessage::ViewerPointer {
                x: 0.5,
                y: 0.5,
                visible: true,
            },
        ] {
            assert!(!msg.sent_by().host_may_send(), "{msg:?}");
            assert!(msg.sent_by().viewer_may_send(), "{msg:?}");
        }
    }

    /// A viewer must never change its own permissions or fake host state.
    #[test]
    fn host_only_messages_are_not_taken_from_the_viewer() {
        for msg in [
            ControlMessage::PermissionsChanged(Permissions::FULL),
            ControlMessage::HostBusy(true),
            ControlMessage::Cursor(CursorShape::Hand),
            ControlMessage::InputBlocked(None),
            ControlMessage::ScreenStopped { reason: "x".into() },
            ControlMessage::HostStats(HostStats {
                cpu_percent: 1.0,
                memory_mb: 1,
                target_kbps: 1,
            }),
        ] {
            assert!(!msg.sent_by().viewer_may_send(), "{msg:?}");
            assert!(msg.sent_by().host_may_send(), "{msg:?}");
        }
    }

    /// Only a host asks to swap, only a viewer agrees: a viewer cannot make
    /// the host watch it unasked, nor a host take the viewer's screen.
    #[test]
    fn swapping_sides() {
        assert!(!ControlMessage::ReverseRequest.sent_by().viewer_may_send());
        let answer = ControlMessage::ReverseAnswer(Some(Permissions::FULL));
        assert!(!answer.sent_by().host_may_send());
        for (version, knows) in [
            ("0.9.0", false),
            ("0.8.3", false),
            ("0.9.1", true),
            ("0.10.0", true),
            ("1.0.0", true),
            ("", false),
        ] {
            assert_eq!(can_reverse(version), knows, "{version}");
        }
    }

    /// An older viewer would end the session over the message.
    #[test]
    fn cursor_shapes_go_to_viewers_that_know_them() {
        assert!(!knows_cursor("0.9.1"));
        assert!(!knows_cursor(""));
        assert!(knows_cursor("0.9.2"));
        assert!(knows_cursor("0.10.0"));
    }

    #[test]
    fn handshake_messages_are_refused_inside_a_session() {
        for msg in [
            ControlMessage::Joined,
            ControlMessage::Rejected {
                reason: RejectReason::UserDeclined,
            },
        ] {
            assert_eq!(msg.sent_by(), SentBy::Handshake);
            assert!(!msg.sent_by().host_may_send(), "{msg:?}");
            assert!(!msg.sent_by().viewer_may_send(), "{msg:?}");
        }
    }

    #[test]
    fn the_hello_says_what_a_build_knows() {
        let hello = hello_version("0.9.3");
        assert_eq!(features(&hello), FEATURES);
        assert!(knows_file_clipboard(&hello) && knows_empty_folders(&hello));
        assert!(knows_file_clipboard("0.9.3.1") && !knows_empty_folders("0.9.3.1"));
        assert!(knows_recording(&hello));
        // 0.9.4 says 2: it passes over a question about a recording.
        assert!(knows_empty_folders("0.9.4.2") && !knows_recording("0.9.4.2"));
        // Older versions go by the first three numbers, as before.
        assert!(can_reverse(&hello) && knows_cursor(&hello));
        // A release number alone says nothing, however high.
        for old in ["0.9.3", "1.0.0", "", "0.9.3.x", "0.9.3."] {
            assert_eq!(features(old), 0, "{old}");
            assert!(!knows_file_clipboard(old) && !knows_recording(old));
        }
    }

    /// Messages are numbered by their place in the enum: the new ones go at
    /// the end, so that older peers read every old message as before.
    #[test]
    fn clipboard_messages_come_last() {
        let last_old = ControlMessage::InputBlocked(None).encode().unwrap()[0];
        let first_new = ControlMessage::ClipboardFiles {
            seq: 0,
            cut: false,
            files: Vec::new(),
        }
        .encode()
        .unwrap()[0];
        assert_eq!(first_new, last_old + 1);
        assert_eq!(
            ControlMessage::ClipboardPasted { seq: 0 }.encode().unwrap()[0],
            last_old + 4
        );
        let image = ControlMessage::ClipboardImage {
            seq: 0,
            width: 0,
            height: 0,
            len: 0,
        };
        assert_eq!(image.encode().unwrap()[0], last_old + 5);
        // Where 0.9.4 has it: nothing may ever come before it.
        let wake = ControlMessage::WakeInfo { macs: Vec::new() };
        assert_eq!(wake.encode().unwrap()[0], last_old + 6);
        let ask = ControlMessage::RecordingRequest { id: 0 };
        assert_eq!(ask.encode().unwrap()[0], last_old + 7);
        let protect = ControlMessage::ProtectView(true);
        assert_eq!(protect.encode().unwrap()[0], last_old + 13);
    }

    #[test]
    fn side_requests_roundtrip() {
        let request = SideRequest::ClipboardImage { seq: u32::MAX };
        let bytes = request.encode().unwrap();
        assert!(bytes.len() <= MAX_SIDE_REQUEST);
        assert_eq!(SideRequest::decode(&bytes).unwrap(), request);
        assert!(SideRequest::decode(&[0x7f]).is_err());
        assert!(SideRequest::decode(&[]).is_err());
    }

    /// The most files one announcement may hold fit a control frame (64 KiB
    /// in peerdesk-net) with a long name each.
    #[test]
    fn a_full_announcement_is_small_enough_for_short_names() {
        let msg = ControlMessage::ClipboardFiles {
            seq: u32::MAX,
            cut: true,
            files: (0..MAX_CLIP_FILES)
                .map(|i| FileEntry {
                    name: format!("folder/file number {i}.txt"),
                    size: u64::MAX,
                })
                .collect(),
        };
        assert!(msg.encode().unwrap().len() <= MAX_CLIP_MESSAGE);
    }

    #[test]
    fn shared_features_work_both_ways() {
        for msg in [
            ControlMessage::Clipboard("x".into()),
            ControlMessage::FileCancel { id: 1 },
            ControlMessage::Ping { nonce: 1 },
            ControlMessage::Text("merhaba".into()),
            ControlMessage::ClipboardFetch { seq: 1 },
            ControlMessage::ClipboardPasted { seq: 1 },
            ControlMessage::ClipboardOffer {
                seq: 1,
                offer: None,
            },
            ControlMessage::ClipboardFiles {
                seq: 1,
                cut: false,
                files: Vec::new(),
            },
            ControlMessage::ClipboardImage {
                seq: 1,
                width: 1,
                height: 1,
                len: 1,
            },
        ] {
            assert!(msg.sent_by().host_may_send(), "{msg:?}");
            assert!(msg.sent_by().viewer_may_send(), "{msg:?}");
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScreenRequest {
    /// 1-based monitor index; 0 = primary.
    pub monitor: u32,
    pub max_fps: u16,
    /// Downscale so the stream fits in this box; 0 = native resolution.
    pub max_width: u32,
    pub max_height: u32,
    /// Maximum bitrate; 0 = choose automatically from resolution and fps.
    /// The host adapts below this to the network.
    pub bitrate_kbps: u32,
    pub encoder: EncoderPreference,
    /// The viewer's decoder handles H.264 High profile (CABAC). WebCodecs does,
    /// the CLI's openh264 decoder does not.
    pub high_profile: bool,
    /// Also stream the host's system audio (what its speakers play).
    pub audio: bool,
}

/// Which video encoder the viewer would like the host to use.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum EncoderPreference {
    /// CPU (openh264): works everywhere.
    #[default]
    Cpu,
    /// GPU (NVENC / AMF / Quick Sync) if the host has one, else CPU.
    Gpu,
}

impl Default for ScreenRequest {
    fn default() -> Self {
        Self {
            monitor: 0,
            max_fps: 60,
            max_width: 0,
            max_height: 0,
            bitrate_kbps: 0,
            encoder: EncoderPreference::Cpu,
            high_profile: false,
            audio: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScreenInfo {
    /// Encoded stream size.
    pub width: u32,
    pub height: u32,
    /// Captured monitor size (input coordinates map to this).
    pub source_width: u32,
    pub source_height: u32,
    pub max_fps: u16,
    pub bitrate_kbps: u32,
    /// Encoder actually in use, e.g. "openh264 (CPU)" or "NVIDIA H.264 Encoder MFT".
    pub encoder: String,
    /// System audio is being streamed too.
    pub audio: bool,
    /// Monitor being shown (same numbering as [`ScreenRequest::monitor`]).
    pub monitor: u32,
    /// All monitors of the host, so the viewer can switch.
    pub monitors: Vec<MonitorDesc>,
}

/// [`MonitorDesc::name`] of the main screen.
pub const PRIMARY_MONITOR: &str = "primary";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonitorDesc {
    /// 1-based, as in [`ScreenRequest::monitor`].
    pub index: u32,
    /// [`PRIMARY_MONITOR`] for the main screen; otherwise its device name,
    /// as for every monitor from hosts before 0.9.1.
    pub name: String,
    pub width: u32,
    pub height: u32,
}

/// First byte of every unidirectional stream: what it carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum UniStreamKind {
    Video = 1,
}

impl UniStreamKind {
    pub fn from_u8(b: u8) -> Option<Self> {
        match b {
            1 => Some(Self::Video),
            _ => None,
        }
    }
}

/// Header in front of every encoded video frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct VideoFrameHeader {
    pub seq: u64,
    pub keyframe: bool,
    pub width: u32,
    pub height: u32,
    /// Host wall clock at capture, microseconds since UNIX epoch.
    pub captured_unix_us: u64,
    /// Capture -> encoded, on the host.
    pub host_latency_us: u32,
    pub encode_us: u32,
}

/// Largest accepted video frame (a 4K keyframe at high quality fits easily).
pub const MAX_VIDEO_FRAME: usize = 16 * 1024 * 1024;

impl VideoFrameHeader {
    /// `[kind u8][header_len u16 LE][header][payload]`
    pub fn encode_with(&self, payload: &[u8]) -> Result<Vec<u8>, ProtoError> {
        let header = postcard::to_stdvec(self)?;
        let mut out = Vec::with_capacity(3 + header.len() + payload.len());
        out.push(UniStreamKind::Video as u8);
        out.extend_from_slice(&(header.len() as u16).to_le_bytes());
        out.extend_from_slice(&header);
        out.extend_from_slice(payload);
        Ok(out)
    }

    /// Parse a buffer produced by [`Self::encode_with`], kind byte already removed.
    pub fn decode_from(buf: &[u8]) -> Result<(Self, &[u8]), ProtoError> {
        let Some((len, rest)) = buf.split_first_chunk::<2>() else {
            return Err(ProtoError::Codec(postcard::Error::DeserializeUnexpectedEnd));
        };
        let len = u16::from_le_bytes(*len) as usize;
        if rest.len() < len {
            return Err(ProtoError::Codec(postcard::Error::DeserializeUnexpectedEnd));
        }
        let (header, payload) = rest.split_at(len);
        Ok((postcard::from_bytes(header)?, payload))
    }
}

/// First byte of every QUIC datagram: what it carries.
pub const DATAGRAM_AUDIO: u8 = 1;

/// One Opus packet (10 ms, 48 kHz stereo), sent as an unreliable datagram:
/// a late audio packet is useless, so it is never retransmitted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioPacketHeader {
    pub seq: u32,
    pub captured_unix_us: u64,
}

impl AudioPacketHeader {
    pub const LEN: usize = 1 + 4 + 8;

    /// `[DATAGRAM_AUDIO][seq u32 LE][captured_unix_us u64 LE][opus]`
    pub fn encode_with(&self, payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(Self::LEN + payload.len());
        out.push(DATAGRAM_AUDIO);
        out.extend_from_slice(&self.seq.to_le_bytes());
        out.extend_from_slice(&self.captured_unix_us.to_le_bytes());
        out.extend_from_slice(payload);
        out
    }

    /// Parse a whole datagram. `None` if it is not a well-formed audio packet.
    pub fn decode(buf: &[u8]) -> Option<(Self, &[u8])> {
        let (&kind, rest) = buf.split_first()?;
        if kind != DATAGRAM_AUDIO {
            return None;
        }
        let (seq, rest) = rest.split_first_chunk::<4>()?;
        let (ts, payload) = rest.split_first_chunk::<8>()?;
        Some((
            Self {
                seq: u32::from_le_bytes(*seq),
                captured_unix_us: u64::from_le_bytes(*ts),
            },
            payload,
        ))
    }
}

#[cfg(test)]
mod video_tests {

    #[test]
    fn audio_roundtrip() {
        let h = AudioPacketHeader {
            seq: 7,
            captured_unix_us: 123_456,
        };
        let buf = h.encode_with(b"opus");
        assert_eq!(AudioPacketHeader::decode(&buf), Some((h, &b"opus"[..])));
        assert_eq!(AudioPacketHeader::decode(&buf[..5]), None);
    }
    use super::*;

    #[test]
    fn frame_roundtrip() {
        let h = VideoFrameHeader {
            seq: 42,
            keyframe: true,
            width: 1920,
            height: 1080,
            captured_unix_us: 1_800_000_000_000_000,
            host_latency_us: 4_200,
            encode_us: 3_100,
        };
        let buf = h.encode_with(b"\0\0\0\x01h264").unwrap();
        assert_eq!(buf[0], UniStreamKind::Video as u8);
        let (h2, payload) = VideoFrameHeader::decode_from(&buf[1..]).unwrap();
        assert_eq!(h2, h);
        assert_eq!(payload, b"\0\0\0\x01h264");
        assert!(VideoFrameHeader::decode_from(&[5]).is_err());
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MouseButton {
    Left,
    Right,
    Middle,
    Back,
    Forward,
}

/// Input from the viewer, applied on the host.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum InputEvent {
    /// Absolute position on the shared monitor, `0.0..=1.0` on both axes.
    /// Normalised so viewer window size and stream scaling don't matter.
    MouseMove {
        x: f32,
        y: f32,
    },
    MouseButton {
        button: MouseButton,
        down: bool,
    },
    /// Wheel delta in Windows units (120 = one notch). Positive `dy` scrolls up.
    Wheel {
        dx: i16,
        dy: i16,
    },
    /// Physical key as a PC set-1 scancode. The host's keyboard layout turns it
    /// into a character, so Turkish Q/F, AltGr etc. behave like a local keyboard.
    Key {
        scancode: u16,
        extended: bool,
        down: bool,
    },
    /// Release every key and button the viewer is holding (focus lost, disconnect).
    ReleaseAll,
}
