//! Who may knock on the doorbell, and how often.
//!
//! - Restricted mode: only devices on an allow-list (the ones we connected
//!   with before) reach the approval dialog; everyone else is turned away
//!   automatically.
//! - Rate limits: per peer ID (stops prompt spam) and for everyone together
//!   (stops spam with throwaway IDs).
//!
//! The approval dialog is always required on top of this.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::Mutex,
    time::{Duration, Instant},
};

use peerdesk_proto::RejectReason;

use crate::NodeId;

const WINDOW: Duration = Duration::from_secs(60);
/// Connection requests one peer ID may make per minute.
const PER_PEER_REQUESTS: usize = 5;
/// Connection requests from everyone together per minute.
const GLOBAL_REQUESTS: usize = 30;

#[derive(Default)]
pub struct Security {
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    /// `Some` = restricted mode: only these peers may ask.
    allowed: Option<HashSet<NodeId>>,
    requests: HashMap<NodeId, VecDeque<Instant>>,
    all_requests: VecDeque<Instant>,
}

impl Security {
    pub fn new() -> Self {
        Self::default()
    }

    /// Restricted mode on (`Some`, with the peers that may still ask) or off.
    pub fn set_allowed(&self, allowed: Option<HashSet<NodeId>>) {
        self.state.lock().unwrap().allowed = allowed;
    }

    pub fn restricted(&self) -> bool {
        self.state.lock().unwrap().allowed.is_some()
    }

    /// Decide whether a connection request may reach the approval dialog.
    pub fn check(&self, peer: NodeId) -> Result<(), RejectReason> {
        let now = Instant::now();
        let mut st = self.state.lock().unwrap();
        if st.allowed.as_ref().is_some_and(|a| !a.contains(&peer)) {
            // Turned away without asking anyone; costs us nothing to repeat.
            return Err(RejectReason::NotAllowed);
        }

        let per_peer = st.requests.entry(peer).or_default();
        prune(per_peer, now);
        if per_peer.len() >= PER_PEER_REQUESTS {
            return Err(RejectReason::RateLimited);
        }
        per_peer.push_back(now);
        prune(&mut st.all_requests, now);
        if st.all_requests.len() >= GLOBAL_REQUESTS {
            return Err(RejectReason::RateLimited);
        }
        st.all_requests.push_back(now);
        st.requests.retain(|_, q| !q.is_empty());
        Ok(())
    }
}

fn prune(q: &mut VecDeque<Instant>, now: Instant) {
    while q.front().is_some_and(|t| now.duration_since(*t) > WINDOW) {
        q.pop_front();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn peer(n: u8) -> NodeId {
        iroh::SecretKey::from_bytes(&[n; 32]).public()
    }

    #[test]
    fn open_mode_only_rate_limits() {
        let s = Security::new();
        for _ in 0..PER_PEER_REQUESTS {
            assert_eq!(s.check(peer(1)), Ok(()));
        }
        assert_eq!(s.check(peer(1)), Err(RejectReason::RateLimited));
        assert_eq!(s.check(peer(2)), Ok(()));
    }

    #[test]
    fn restricted_mode_turns_strangers_away() {
        let s = Security::new();
        s.set_allowed(Some([peer(1)].into()));
        assert!(s.restricted());
        assert_eq!(s.check(peer(1)), Ok(()));
        assert_eq!(s.check(peer(2)), Err(RejectReason::NotAllowed));
        s.set_allowed(None);
        assert_eq!(s.check(peer(2)), Ok(()));
    }
}
