//! PeerDesk networking layer on top of iroh.
//!
//! - [`identity`]: persistent node key (Node ID = public key).
//! - [`Node`]: the local iroh endpoint; dials peers by ID and accepts incoming sessions.
//! - [`Session`]: one authenticated peer connection with a framed control stream.

pub mod identity;
mod session;

use std::time::Duration;

use anyhow::{Context, Result};
use iroh::{Endpoint, RelayMode, RelayUrl, SecretKey, endpoint::presets};

pub use iroh::EndpointId as NodeId;
pub use peerdesk_proto::ALPN;
pub use session::{IncomingSession, PathInfo, PathKind, Session};

/// Which relay servers to use for hole punching coordination and fallback.
#[derive(Debug, Clone, Default)]
pub enum RelayChoice {
    /// n0's free public relays (default).
    #[default]
    Default,
    /// Self-hosted `iroh-relay` servers.
    Custom(Vec<RelayUrl>),
    /// No relay at all: only LAN / directly reachable peers.
    Disabled,
}

impl RelayChoice {
    fn mode(&self) -> RelayMode {
        match self {
            RelayChoice::Default => RelayMode::Default,
            RelayChoice::Custom(urls) => RelayMode::custom(urls.iter().cloned()),
            RelayChoice::Disabled => RelayMode::Disabled,
        }
    }
}

/// The local PeerDesk node.
#[derive(Debug, Clone)]
pub struct Node {
    endpoint: Endpoint,
}

impl Node {
    /// Bind a new endpoint with the given identity.
    pub async fn bind(secret_key: SecretKey, relay: RelayChoice) -> Result<Self> {
        let endpoint = Endpoint::builder(presets::N0)
            .secret_key(secret_key)
            .alpns(vec![ALPN.to_vec()])
            .relay_mode(relay.mode())
            .bind()
            .await
            .context("failed to bind iroh endpoint")?;
        Ok(Self { endpoint })
    }

    /// This node's ID. Share it with the peer.
    pub fn id(&self) -> NodeId {
        self.endpoint.id()
    }

    /// Wait until the endpoint is reachable (home relay connected), with a timeout.
    /// Returns `false` on timeout; direct/LAN connections may still work.
    pub async fn wait_online(&self, timeout: Duration) -> bool {
        tokio::time::timeout(timeout, self.endpoint.online())
            .await
            .is_ok()
    }

    /// Current home relay, if connected.
    pub fn home_relay(&self) -> Option<RelayUrl> {
        self.endpoint.addr().relay_urls().next().cloned()
    }

    /// Dial a peer by its Node ID and run the client side of the handshake.
    pub async fn connect(&self, peer: NodeId) -> Result<Session> {
        let conn = self
            .endpoint
            .connect(peer, ALPN)
            .await
            .with_context(|| format!("could not connect to {}", peer.fmt_short()))?;
        Session::client_handshake(conn).await
    }

    /// Wait for the next incoming session. `None` once the endpoint is closed.
    pub async fn accept(&self) -> Option<Result<IncomingSession>> {
        loop {
            let incoming = self.endpoint.accept().await?;
            let accepting = match incoming.accept() {
                Ok(a) => a,
                Err(err) => {
                    tracing::debug!("dropped incoming connection: {err:#}");
                    continue;
                }
            };
            return Some(IncomingSession::from_accepting(accepting).await);
        }
    }

    /// Gracefully close all connections.
    pub async fn close(&self) {
        self.endpoint.close().await;
    }
}

/// Parse a Node ID typed by the user, tolerating surrounding whitespace.
pub fn parse_node_id(s: &str) -> Result<NodeId> {
    s.trim().parse().context("invalid PeerDesk ID")
}
