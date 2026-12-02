//! PeerDesk wire protocol.
//!
//! All control messages are encoded with `postcard` and sent length-prefixed
//! over the control bi-stream. Video frames travel on their own uni-streams
//! (see `peerdesk-net`), and file transfers use `iroh-blobs`.

use serde::{Deserialize, Serialize};

/// ALPN identifier negotiated during the QUIC handshake.
pub const ALPN: &[u8] = b"peerdesk/1";

/// Bumped on every incompatible change to [`ControlMessage`].
pub const PROTOCOL_VERSION: u16 = 1;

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
    },
    /// Host's answer after the approval dialog / password check.
    Accepted {
        granted: Permissions,
    },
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
            },
            ControlMessage::Accepted {
                granted: Permissions::VIEW_ONLY,
            },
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
        ];
        for msg in messages {
            let bytes = msg.encode().unwrap();
            assert_eq!(ControlMessage::decode(&bytes).unwrap(), msg);
        }
    }
}
