//! PeerDesk networking layer on top of iroh.
//!
//! Every node runs two endpoints:
//!
//! - **Doorbell** (the user's permanent ID): relay-only, it has no IP
//!   transports at all. Connection requests, password check and the approval
//!   dialog happen here, so a stranger who knows the ID never learns our IP.
//! - **Session endpoint** (fresh key on every start): direct P2P allowed. Its
//!   address is handed out only after approval, together with a single-use
//!   token, in [`peerdesk_proto::SessionTicket`]. The whole session (control,
//!   video, file transfer) runs here. In private mode it is relay-only too.
//!
//! Modules:
//! - [`identity`]: persistent node key, DPAPI-encrypted on Windows.
//! - [`security`]: passwords and rate limits.
//! - [`Session`]: one approved peer connection with a framed control stream.

mod dpapi;
pub mod identity;
pub mod security;
mod session;

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex as StdMutex},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use iroh::{
    Endpoint, EndpointAddr, RelayMode, RelayUrl, SecretKey,
    address_lookup::{AddrFilter, MemoryLookup},
    endpoint::{Connection, QuicTransportConfig, RecvStream, SendStream, presets},
    protocol::{AcceptError, ProtocolHandler, Router},
};
use peerdesk_proto::{Permissions, SESSION_ALPN};
use tokio::sync::{Mutex, mpsc, oneshot};

pub use iroh::EndpointId as NodeId;
pub use peerdesk_proto::ALPN;
pub use peerdesk_transfer::Transfer;
pub use security::Security;
pub use session::{IncomingSession, PathInfo, PathKind, Rejected, Session};

/// How long an approved peer has to show up on the session endpoint.
const TICKET_TTL: Duration = Duration::from_secs(30);
/// A session is considered dead after this long without any packet.
pub const SESSION_IDLE_TIMEOUT: Duration = Duration::from_secs(8);

/// Which relay servers to use for hole punching coordination and fallback.
#[derive(Debug, Clone, Default)]
pub enum RelayChoice {
    /// n0's free public relays (default).
    #[default]
    Default,
    /// Self-hosted `iroh-relay` servers.
    Custom(Vec<RelayUrl>),
    /// No relay at all: only LAN / directly reachable peers. The IP address
    /// cannot be hidden in this mode.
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

#[derive(Debug, Clone)]
pub struct NodeOptions {
    pub relay: RelayChoice,
    /// Upload limit for file transfers in bytes/s. `None` = unlimited.
    pub upload_limit: Option<u64>,
    /// Never use direct connections: the IP stays hidden even from approved
    /// peers. Costs latency and bandwidth.
    pub private: bool,
    /// Ask for the one-time or permanent password before the approval dialog.
    pub require_password: bool,
    /// Where the permanent password hash lives.
    pub config_dir: PathBuf,
}

impl Default for NodeOptions {
    fn default() -> Self {
        Self {
            relay: RelayChoice::Default,
            upload_limit: None,
            private: false,
            require_password: false,
            config_dir: identity::default_config_dir(),
        }
    }
}

/// State shared by the node, its protocol handlers and pending sessions.
pub(crate) struct Shared {
    pub(crate) session_ep: Endpoint,
    /// Addresses of session peers, so file transfers can dial them by ID.
    pub(crate) lookup: MemoryLookup,
    pub(crate) tickets: StdMutex<HashMap<[u8; 32], PendingTicket>>,
    pub(crate) security: Security,
}

pub(crate) struct PendingTicket {
    pub(crate) expires: Instant,
    pub(crate) tx: oneshot::Sender<JoinedConn>,
}

/// A session-endpoint connection that presented a valid ticket.
pub(crate) struct JoinedConn {
    pub(crate) conn: Connection,
    pub(crate) send: SendStream,
    pub(crate) recv: RecvStream,
}

impl Shared {
    /// Remember a session peer's address (only if it matches the connection).
    pub(crate) fn remember(&self, addr: EndpointAddr) {
        self.lookup.add_endpoint_info(addr);
    }
}

/// Doorbell: runs the pre-approval handshake for each connection in its own
/// task, then hands requests that passed the password check to [`Node::accept`].
#[derive(Clone)]
struct DoorProtocol {
    tx: mpsc::Sender<IncomingSession>,
    shared: Arc<Shared>,
}

impl std::fmt::Debug for DoorProtocol {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DoorProtocol")
    }
}

impl ProtocolHandler for DoorProtocol {
    async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
        let peer = connection.remote_id();
        match IncomingSession::handshake(connection, self.shared.clone()).await {
            Ok(Some(incoming)) => {
                // The session keeps its own clone, so the connection outlives this call.
                self.tx
                    .send(incoming)
                    .await
                    .map_err(|_| AcceptError::from_err(std::io::Error::other("node shut down")))?;
            }
            Ok(None) => {}
            Err(e) => tracing::debug!("handshake with {} failed: {e:#}", peer.fmt_short()),
        }
        Ok(())
    }
}

/// Session endpoint: accepts only connections that carry a valid ticket.
#[derive(Clone)]
struct SessionProtocol {
    shared: Arc<Shared>,
}

impl std::fmt::Debug for SessionProtocol {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SessionProtocol")
    }
}

impl ProtocolHandler for SessionProtocol {
    async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
        if let Err(e) = session::accept_join(connection, &self.shared).await {
            tracing::debug!("session join refused: {e:#}");
        }
        Ok(())
    }
}

/// The local PeerDesk node.
pub struct Node {
    door: Router,
    session: Router,
    incoming: Mutex<mpsc::Receiver<IncomingSession>>,
    shared: Arc<Shared>,
    transfer: Transfer,
}

impl Node {
    /// Bind both endpoints. `secret_key` is the permanent identity;
    /// `data_dir` holds the transfer store.
    pub async fn bind(secret_key: SecretKey, data_dir: &Path, opts: NodeOptions) -> Result<Self> {
        let relay_disabled = matches!(opts.relay, RelayChoice::Disabled);
        if relay_disabled && opts.private {
            bail!("private mode needs a relay");
        }

        let mut door = Endpoint::builder(presets::N0)
            .secret_key(secret_key)
            .relay_mode(opts.relay.mode());
        if !relay_disabled {
            // No UDP socket at all: nothing but the relay URL can leak.
            door = door
                .clear_ip_transports()
                .addr_filter(AddrFilter::relay_only());
        }
        let door = door
            .bind()
            .await
            .context("failed to bind doorbell endpoint")?;

        let lookup = MemoryLookup::new();
        // Fresh key, nothing published: only approved peers learn its address.
        // Notice a vanished peer (crash, cable pulled) within seconds instead of
        // the default ~30 s, so held keys are released and the viewer can react.
        let transport = QuicTransportConfig::builder()
            .keep_alive_interval(Duration::from_secs(2))
            .max_idle_timeout(Some(
                SESSION_IDLE_TIMEOUT
                    .try_into()
                    .map_err(|e| anyhow::anyhow!("idle timeout: {e}"))?,
            ))
            .build();
        let mut session_ep = Endpoint::builder(presets::N0)
            .transport_config(transport)
            .clear_address_lookup()
            .address_lookup(lookup.clone())
            .relay_mode(opts.relay.mode());
        if opts.private {
            session_ep = session_ep.clear_ip_transports();
        }
        let session_ep = session_ep
            .bind()
            .await
            .context("failed to bind session endpoint")?;

        let shared = Arc::new(Shared {
            session_ep: session_ep.clone(),
            lookup,
            tickets: StdMutex::new(HashMap::new()),
            security: Security::load(&opts.config_dir, opts.require_password)?,
        });

        let transfer = Transfer::open(
            session_ep.clone(),
            &data_dir.join("blobs"),
            opts.upload_limit,
        )
        .await?;
        let (tx, rx) = mpsc::channel(8);
        let door = Router::builder(door)
            .accept(
                ALPN,
                DoorProtocol {
                    tx,
                    shared: shared.clone(),
                },
            )
            .spawn();
        let session = Router::builder(session_ep)
            .accept(
                SESSION_ALPN,
                SessionProtocol {
                    shared: shared.clone(),
                },
            )
            .accept(peerdesk_transfer::ALPN, transfer.protocol())
            .spawn();
        Ok(Self {
            door,
            session,
            incoming: Mutex::new(rx),
            shared,
            transfer,
        })
    }

    /// This node's permanent ID. Share it with the peer.
    pub fn id(&self) -> NodeId {
        self.door.endpoint().id()
    }

    /// File transfer service.
    pub fn transfer(&self) -> &Transfer {
        &self.transfer
    }

    /// Passwords and rate limits.
    pub fn security(&self) -> &Security {
        &self.shared.security
    }

    /// Wait until the node is reachable (home relay connected), with a timeout.
    /// Returns `false` on timeout; direct/LAN connections may still work.
    pub async fn wait_online(&self, timeout: Duration) -> bool {
        tokio::time::timeout(timeout, async {
            tokio::join!(self.door.endpoint().online(), self.session_ep().online())
        })
        .await
        .is_ok()
    }

    /// Current home relay, if connected.
    pub fn home_relay(&self) -> Option<RelayUrl> {
        self.door.endpoint().addr().relay_urls().next().cloned()
    }

    fn session_ep(&self) -> &Endpoint {
        self.session.endpoint()
    }

    /// Ask `peer` for a session. Waits for the remote user's approval.
    /// Fails with [`Rejected`] if the host refused (e.g. password needed).
    pub async fn connect(&self, peer: NodeId, password: Option<String>) -> Result<Session> {
        let conn = self
            .door
            .endpoint()
            .connect(peer, ALPN)
            .await
            .with_context(|| format!("could not connect to {}", peer.fmt_short()))?;
        session::client_handshake(conn, &self.shared, password).await
    }

    /// Wait for the next connection request that passed the password check.
    /// `None` once the node is shut down.
    pub async fn accept(&self) -> Option<IncomingSession> {
        self.incoming.lock().await.recv().await
    }

    /// Gracefully close all connections and the transfer store.
    pub async fn close(&self) {
        for router in [&self.door, &self.session] {
            if let Err(e) = router.shutdown().await {
                tracing::warn!("router shutdown: {e}");
            }
        }
        self.transfer.shutdown().await;
    }
}

/// Parse a Node ID typed by the user, tolerating surrounding whitespace.
pub fn parse_node_id(s: &str) -> Result<NodeId> {
    s.trim().parse().context("invalid PeerDesk ID")
}

/// Grant only what the host allows and the peer asked for.
pub fn intersect(a: Permissions, b: Permissions) -> Permissions {
    Permissions {
        view: a.view && b.view,
        control: a.control && b.control,
        file_transfer: a.file_transfer && b.file_transfer,
        clipboard: a.clipboard && b.clipboard,
        audio: a.audio && b.audio,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The doorbell (the public ID) must never be able to reveal an IP address:
    /// no UDP socket, no IP in its address. Only the session endpoint has them.
    #[tokio::test]
    async fn doorbell_has_no_ip_transport() {
        let dir = std::env::temp_dir().join(format!("peerdesk-door-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let opts = NodeOptions {
            config_dir: dir.clone(),
            ..Default::default()
        };
        let node = Node::bind(SecretKey::generate(), &dir, opts).await.unwrap();
        let door = node.door.endpoint();
        assert!(
            door.bound_sockets().is_empty(),
            "{:?}",
            door.bound_sockets()
        );
        assert_eq!(door.addr().ip_addrs().count(), 0);
        assert!(!node.session_ep().bound_sockets().is_empty());
        assert_ne!(node.session_ep().id(), node.id());
        node.close().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn private_mode_has_no_ip_transport_at_all() {
        let dir = std::env::temp_dir().join(format!("peerdesk-priv-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let opts = NodeOptions {
            private: true,
            config_dir: dir.clone(),
            ..Default::default()
        };
        let node = Node::bind(SecretKey::generate(), &dir, opts).await.unwrap();
        assert!(node.session_ep().bound_sockets().is_empty());
        node.close().await;
        let _ = std::fs::remove_dir_all(&dir);
    }
}
