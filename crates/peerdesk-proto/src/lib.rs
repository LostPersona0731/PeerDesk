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
        ];
        for msg in messages {
            let bytes = msg.encode().unwrap();
            assert_eq!(ControlMessage::decode(&bytes).unwrap(), msg);
        }
    }
}
