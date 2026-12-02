//! File transfer (Aşama 2).
//!
//! Wraps `iroh-blobs`: BLAKE3-verified, resumable, folder support,
//! bandwidth limit so screen sharing keeps priority.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Progress {
    pub done_bytes: u64,
    pub total_bytes: u64,
    pub bytes_per_sec: u64,
}
