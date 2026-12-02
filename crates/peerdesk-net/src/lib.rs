//! Networking layer (Aşama 1).
//!
//! Will wrap an `iroh::Endpoint`: Node ID management, dialing by ID,
//! the control bi-stream, per-frame video uni-streams and stream priorities
//! (input > cursor > audio > video > file transfer).

pub use peerdesk_proto::ALPN;

/// Where a connection currently flows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathKind {
    Direct,
    Relay,
}
