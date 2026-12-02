//! PeerDesk networking layer on top of iroh.
//!
//! - [`identity`]: persistent node key (Node ID = public key).
//! - [`Node`]: the local iroh endpoint; dials peers by ID, accepts incoming
//!   sessions and serves file transfers.
//! - [`Session`]: one authenticated peer connection with a framed control stream.

pub mod identity;
mod session;

use std::{path::Path, time::Duration};

use anyhow::{Context, Result};
use iroh::{
    Endpoint, RelayMode, RelayUrl, SecretKey,
    endpoint::{Connection, presets},
    protocol::{AcceptError, ProtocolHandler, Router},
};
use tokio::sync::{Mutex, mpsc};

pub use iroh::EndpointId as NodeId;
pub use peerdesk_proto::ALPN;
pub use peerdesk_transfer::Transfer;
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

#[derive(Debug, Clone, Default)]
pub struct NodeOptions {
    pub relay: RelayChoice,
    /// Upload limit for file transfers in bytes/s. `None` = unlimited.
    pub upload_limit: Option<u64>,
}

/// Hands PeerDesk connections from the router to [`Node::accept`].
#[derive(Debug, Clone)]
struct PeerDeskProtocol {
    tx: mpsc::Sender<Connection>,
}

impl ProtocolHandler for PeerDeskProtocol {
    async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
        // The session keeps its own clone, so the connection outlives this call.
        self.tx
            .send(connection)
            .await
            .map_err(|_| AcceptError::from_err(std::io::Error::other("node shut down")))
    }
}

/// The local PeerDesk node.
pub struct Node {
    router: Router,
    incoming: Mutex<mpsc::Receiver<Connection>>,
    transfer: Transfer,
}

impl Node {
    /// Bind a new endpoint with the given identity. `data_dir` holds the transfer store.
    pub async fn bind(secret_key: SecretKey, data_dir: &Path, opts: NodeOptions) -> Result<Self> {
        let endpoint = Endpoint::builder(presets::N0)
            .secret_key(secret_key)
            .relay_mode(opts.relay.mode())
            .bind()
            .await
            .context("failed to bind iroh endpoint")?;
        let transfer =
            Transfer::open(endpoint.clone(), &data_dir.join("blobs"), opts.upload_limit).await?;
        let (tx, rx) = mpsc::channel(8);
        let router = Router::builder(endpoint)
            .accept(ALPN, PeerDeskProtocol { tx })
            .accept(iroh_blobs_alpn(), transfer.protocol())
            .spawn();
        Ok(Self {
            router,
            incoming: Mutex::new(rx),
            transfer,
        })
    }

    fn endpoint(&self) -> &Endpoint {
        self.router.endpoint()
    }

    /// This node's ID. Share it with the peer.
    pub fn id(&self) -> NodeId {
        self.endpoint().id()
    }

    /// File transfer service.
    pub fn transfer(&self) -> &Transfer {
        &self.transfer
    }

    /// Wait until the endpoint is reachable (home relay connected), with a timeout.
    /// Returns `false` on timeout; direct/LAN connections may still work.
    pub async fn wait_online(&self, timeout: Duration) -> bool {
        tokio::time::timeout(timeout, self.endpoint().online())
            .await
            .is_ok()
    }

    /// Current home relay, if connected.
    pub fn home_relay(&self) -> Option<RelayUrl> {
        self.endpoint().addr().relay_urls().next().cloned()
    }

    /// Dial a peer by its Node ID and run the client side of the handshake.
    pub async fn connect(&self, peer: NodeId) -> Result<Session> {
        let conn = self
            .endpoint()
            .connect(peer, ALPN)
            .await
            .with_context(|| format!("could not connect to {}", peer.fmt_short()))?;
        Session::client_handshake(conn).await
    }

    /// Wait for the next incoming session. `None` once the node is shut down.
    pub async fn accept(&self) -> Option<Result<IncomingSession>> {
        let conn = self.incoming.lock().await.recv().await?;
        Some(IncomingSession::from_connection(conn).await)
    }

    /// Gracefully close all connections and the transfer store.
    pub async fn close(&self) {
        if let Err(e) = self.router.shutdown().await {
            tracing::warn!("router shutdown: {e}");
        }
        self.transfer.shutdown().await;
    }
}

fn iroh_blobs_alpn() -> &'static [u8] {
    peerdesk_transfer::ALPN
}

/// Parse a Node ID typed by the user, tolerating surrounding whitespace.
pub fn parse_node_id(s: &str) -> Result<NodeId> {
    s.trim().parse().context("invalid PeerDesk ID")
}
