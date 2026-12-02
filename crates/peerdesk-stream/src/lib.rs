//! Screen streaming pipeline.
//!
//! Host: capture thread -> latest-frame slot -> encoder thread -> one QUIC
//! uni-stream per frame. At most [`MAX_IN_FLIGHT`] frames may be unacknowledged;
//! while the network is behind, new screen updates overwrite each other in the
//! slot instead of queueing, so latency stays bounded and the newest picture wins.
//!
//! Viewer: reads frame streams, acknowledges each, hands the payload to a decoder.

pub mod audio;
pub mod host;
pub mod rate;
mod usage;
pub mod viewer;

/// Frames sent but not yet acknowledged by the viewer.
pub const MAX_IN_FLIGHT: u64 = 2;
