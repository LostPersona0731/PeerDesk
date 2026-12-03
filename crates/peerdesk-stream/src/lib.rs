//! Screen streaming pipeline.
//!
//! Host: capture thread -> latest-frame slot -> encoder thread -> one QUIC
//! uni-stream per frame. Only about one round trip's worth of frames may be
//! unacknowledged (see [`in_flight_limit`]);
//! while the network is behind, new screen updates overwrite each other in the
//! slot instead of queueing, so latency stays bounded and the newest picture wins.
//!
//! Viewer: reads frame streams, acknowledges each, hands the payload to a decoder.

pub mod audio;
pub mod host;
pub mod rate;
mod usage;
pub mod viewer;

use std::time::Duration;

/// Frames that may be sent but not yet acknowledged by the viewer.
///
/// Enough to keep the pipe busy for one round trip (otherwise a far-away
/// viewer gets fewer frames than the screen produces), never so many that a
/// slow link builds up a long queue: the bitrate controller reacts to that.
pub fn in_flight_limit(round_trip: Option<Duration>, fps: u32) -> u64 {
    const MIN: u64 = 2;
    const MAX: u64 = 6;
    let Some(rtt) = round_trip else { return MIN };
    let frame = Duration::from_secs(1) / fps.max(1);
    let per_rtt = rtt.as_micros().div_ceil(frame.as_micros().max(1)) as u64;
    (per_rtt + 1).clamp(MIN, MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn in_flight_follows_round_trip() {
        let ms = Duration::from_millis;
        assert_eq!(in_flight_limit(None, 60), 2);
        assert_eq!(in_flight_limit(Some(ms(1)), 60), 2);
        assert_eq!(in_flight_limit(Some(ms(30)), 60), 3);
        assert_eq!(in_flight_limit(Some(ms(50)), 60), 5);
        assert_eq!(in_flight_limit(Some(ms(300)), 60), 6);
        assert_eq!(in_flight_limit(Some(ms(50)), 30), 3);
    }
}
