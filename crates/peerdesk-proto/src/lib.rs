//! PeerDesk wire protocol.
//!
//! All control messages are encoded with `postcard` and sent length-prefixed
//! over the control bi-stream. Video frames travel on their own uni-streams
//! (see `peerdesk-net`), and file transfers use `iroh-blobs`.

use serde::{Deserialize, Serialize};

/// ALPN of the public "doorbell" endpoint (the user's ID). Relay-only: the
/// connection request, password check and approval happen here, so nobody
/// learns our IP address before the user accepts.
pub const ALPN: &[u8] = b"peerdesk/2";

/// ALPN of the session endpoint (ephemeral key, direct P2P allowed). Its
/// address is only handed out in [`SessionTicket`] after approval.
pub const SESSION_ALPN: &[u8] = b"peerdesk-session/2";

/// Bumped on every incompatible change to [`ControlMessage`].
pub const PROTOCOL_VERSION: u16 = 2;

/// What the connecting peer is allowed to do. Granted by the host on approval.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Permissions {
    pub view: bool,
    pub control: bool,
    pub file_transfer: bool,
    pub clipboard: bool,
}

impl Permissions {
    pub const VIEW_ONLY: Self = Self {
        view: true,
        control: false,
        file_transfer: false,
        clipboard: false,
    };

    pub const FULL: Self = Self {
        view: true,
        control: true,
        file_transfer: true,
        clipboard: true,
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
        /// Sent only over the encrypted connection to the verified host ID.
        password: Option<String>,
    },
    /// Host's answer after the password check and approval dialog. The
    /// session continues on a new connection to `ticket.addr`.
    Accepted {
        granted: Permissions,
        ticket: SessionTicket,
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
    /// Plain text message (Aşama 1 test channel).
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
    /// Host stopped the stream (error, permission, monitor gone...).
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
    WrongPassword,
    PasswordRequired,
    InvalidTicket,
    NotTrusted,
    RateLimited,
    IncompatibleVersion,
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let messages = [
            ControlMessage::Hello {
                protocol_version: PROTOCOL_VERSION,
                app_version: "0.1.0".into(),
                requested: Permissions::FULL,
                password: Some("123456".into()),
            },
            ControlMessage::Accepted {
                granted: Permissions::VIEW_ONLY,
                ticket: SessionTicket {
                    addr: vec![1, 2, 3],
                    token: [7; 32],
                },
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
            ControlMessage::Input(InputEvent::Key {
                scancode: 0x38,
                extended: true,
                down: true,
            }),
            ControlMessage::Input(InputEvent::MouseMove { x: 0.25, y: 1.0 }),
        ];
        for msg in messages {
            let bytes = msg.encode().unwrap();
            assert_eq!(ControlMessage::decode(&bytes).unwrap(), msg);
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
    /// 0 = choose automatically from resolution and fps.
    pub bitrate_kbps: u32,
}

impl Default for ScreenRequest {
    fn default() -> Self {
        Self {
            monitor: 0,
            max_fps: 60,
            max_width: 0,
            max_height: 0,
            bitrate_kbps: 0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScreenInfo {
    /// Encoded stream size.
    pub width: u32,
    pub height: u32,
    /// Captured monitor size (input coordinates map to this).
    pub source_width: u32,
    pub source_height: u32,
    pub max_fps: u16,
    pub bitrate_kbps: u32,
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

#[cfg(test)]
mod video_tests {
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
