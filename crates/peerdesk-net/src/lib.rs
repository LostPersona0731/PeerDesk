//! PeerDesk networking layer on top of iroh.
//!
//! Every node runs two endpoints:
//!
//! - **Doorbell** (the user's permanent ID): relay-only, it has no IP
//!   transports at all. Connection requests, the allow-list check and the approval
//!   dialog happen here, so a stranger who knows the ID never learns our IP.
//! - **Session endpoint** (fresh key on every start): direct P2P allowed. Its
//!   address is handed out only after approval, together with a single-use
//!   token, in [`peerdesk_proto::SessionTicket`]. The whole session (control,
//!   video, file transfer) runs here. In private mode it is relay-only too.
//!   Its UDP port is a random free one unless [`NodeOptions::port`] fixes it.
//!
//! Modules:
//! - [`identity`]: persistent node key, DPAPI-encrypted on Windows.
//! - [`lan`]: finding other devices on the local network.
//! - [`security`]: restricted mode (allow-list) and rate limits.
//! - [`Session`]: one approved peer connection with a framed control stream.

mod dpapi;
pub mod identity;
pub mod lan;
pub mod security;
mod session;
pub mod wake;

use std::{
    collections::HashMap,
    net::{Ipv4Addr, Ipv6Addr, SocketAddr},
    path::Path,
    sync::{Arc, Mutex as StdMutex},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use iroh::{
    Endpoint, EndpointAddr, RelayMode, RelayUrl,
    address_lookup::{AddrFilter, MemoryLookup},
    endpoint::{BindOpts, Connection, QuicTransportConfig, RecvStream, SendStream, presets},
    protocol::{AcceptError, ProtocolHandler, Router},
};
use peerdesk_proto::{Permissions, SESSION_ALPN};
use tokio::sync::{Mutex, mpsc, oneshot};

pub use iroh::EndpointId as NodeId;
/// Identity key; the app also makes throwaway ones (incognito mode).
pub use iroh::SecretKey;
pub use peerdesk_proto::ALPN;
pub use peerdesk_transfer::Transfer;
pub use security::Security;
use session::Knock;
pub use session::{
    APPROVAL_TIMEOUT, IncomingRequest, IncomingSession, PathInfo, PathKind, Rejected, Session,
};

/// How long an approved peer has to show up on the session endpoint.
const TICKET_TTL: Duration = Duration::from_secs(30);
/// A session is considered dead after this long without any packet.
pub const SESSION_IDLE_TIMEOUT: Duration = Duration::from_secs(8);
/// How long a fixed port is waited for before it counts as taken: a node
/// closed a moment ago still holds it until its last handle goes.
const PORT_GRACE: Duration = Duration::from_secs(2);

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
    /// UDP port for direct connections (the session endpoint's), on IPv4 and,
    /// where it can, IPv6; 0 = a free one at random. A fixed port can be
    /// forwarded on a router; when it is still taken after a short wait (2 s),
    /// [`Node::bind`] fails with [`PortInUse`]. Unused in private mode.
    pub port: u16,
}

impl Default for NodeOptions {
    fn default() -> Self {
        Self {
            relay: RelayChoice::Default,
            upload_limit: None,
            private: false,
            port: 0,
        }
    }
}

/// The UDP port chosen in [`NodeOptions::port`] is taken by another program,
/// or Windows keeps it for itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("UDP port {0} is in use")]
pub struct PortInUse(pub u16);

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
/// task, then hands requests that passed the automatic checks to [`Node::accept`].
/// Requests turned away for their version go to [`Node::incompatible`].
#[derive(Clone)]
struct DoorProtocol {
    tx: mpsc::Sender<IncomingSession>,
    incompatible_tx: mpsc::Sender<NodeId>,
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
            Ok(Knock::Ready(incoming)) => {
                // The session keeps its own clone, so the connection outlives this call.
                self.tx
                    .send(*incoming)
                    .await
                    .map_err(|_| AcceptError::from_err(std::io::Error::other("node shut down")))?;
            }
            Ok(Knock::Incompatible) => {
                // A full channel means reports pile up unread: drop this one.
                let _ = self.incompatible_tx.try_send(peer);
            }
            Ok(Knock::Refused) => {}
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
    incompatible: Mutex<mpsc::Receiver<NodeId>>,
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
        let fixed_port = (!opts.private && opts.port != 0).then_some(opts.port);
        if let Some(port) = fixed_port {
            // The node this one replaces lets go of its sockets when the last
            // handle to it goes (not on `close`), which can be a moment later.
            let deadline = Instant::now() + PORT_GRACE;
            while port_taken(port) && Instant::now() < deadline {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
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
        } else if let Some(port) = fixed_port {
            // In place of the default sockets on random ports. IPv6 may be
            // missing, as by default.
            session_ep = session_ep
                .clear_ip_transports()
                .bind_addr(SocketAddr::from((Ipv4Addr::UNSPECIFIED, port)))?
                .bind_addr_with_opts(
                    SocketAddr::from((Ipv6Addr::UNSPECIFIED, port)),
                    BindOpts::default().set_is_required(false),
                )?;
        }
        let session_ep = match session_ep.bind().await {
            Ok(ep) => ep,
            Err(e) => {
                door.close().await;
                if let Some(port) = fixed_port.filter(|&p| port_taken(p)) {
                    return Err(PortInUse(port).into());
                }
                return Err(anyhow::Error::from(e).context("failed to bind session endpoint"));
            }
        };

        let shared = Arc::new(Shared {
            session_ep: session_ep.clone(),
            lookup,
            tickets: StdMutex::new(HashMap::new()),
            security: Security::new(),
        });

        let transfer = Transfer::open(
            session_ep.clone(),
            &data_dir.join("blobs"),
            opts.upload_limit,
        )
        .await?;
        let (tx, rx) = mpsc::channel(8);
        let (incompatible_tx, incompatible_rx) = mpsc::channel(8);
        let door = Router::builder(door)
            .accept(
                ALPN,
                DoorProtocol {
                    tx,
                    incompatible_tx,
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
            incompatible: Mutex::new(incompatible_rx),
            shared,
            transfer,
        })
    }

    /// This node's permanent ID. Share it with the peer.
    pub fn id(&self) -> NodeId {
        self.door.endpoint().id()
    }

    /// The permanent identity, to sign local network announcements with.
    pub fn secret_key(&self) -> &SecretKey {
        self.door.endpoint().secret_key()
    }

    /// File transfer service.
    pub fn transfer(&self) -> &Transfer {
        &self.transfer
    }

    /// Restricted mode and rate limits.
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

    /// The UDP port direct connections arrive on (the IPv4 one if there are
    /// two); `None` in private mode, which has no IP sockets.
    pub fn port(&self) -> Option<u16> {
        let sockets = self.session_ep().bound_sockets();
        sockets
            .iter()
            .find(|a| a.is_ipv4())
            .or(sockets.first())
            .map(SocketAddr::port)
    }

    fn session_ep(&self) -> &Endpoint {
        self.session.endpoint()
    }

    /// Ask `peer` for a session, introducing ourselves as `name` (`None` =
    /// stay unnamed). Waits for the remote user's approval. Fails with
    /// [`Rejected`] if the host refused.
    pub async fn connect(&self, peer: NodeId, name: Option<String>) -> Result<Session> {
        let conn = self
            .door
            .endpoint()
            .connect(peer, ALPN)
            .await
            .with_context(|| format!("could not connect to {}", peer.fmt_short()))?;
        session::client_handshake(conn, &self.shared, name).await
    }

    /// Wait for the next connection request that passed the automatic checks.
    /// `None` once the node is shut down.
    pub async fn accept(&self) -> Option<IncomingSession> {
        self.incoming.lock().await.recv().await
    }

    /// Wait for the next request that was refused because the two versions do
    /// not match and that would otherwise have been put to the user. `None`
    /// once the node is shut down.
    pub async fn incompatible(&self) -> Option<NodeId> {
        self.incompatible.lock().await.recv().await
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

/// Whether UDP `port` cannot be had on IPv4: another program holds it, or
/// Windows keeps it for itself (an excluded port range).
fn port_taken(port: u16) -> bool {
    std::net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, port)).is_err()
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
        let node = Node::bind(SecretKey::generate(), &dir, NodeOptions::default())
            .await
            .unwrap();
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
            ..Default::default()
        };
        let node = Node::bind(SecretKey::generate(), &dir, opts).await.unwrap();
        assert!(node.session_ep().bound_sockets().is_empty());
        assert_eq!(node.port(), None);
        node.close().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Two nodes that find each other without any relay, and the doorbell
    /// connection from the second to the first.
    async fn offline_pair(tag: &str) -> (Node, Node, Connection) {
        let opts = NodeOptions {
            relay: RelayChoice::Disabled,
            ..Default::default()
        };
        let dir = std::env::temp_dir().join(format!("peerdesk-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let host = Node::bind(SecretKey::generate(), &dir.join("a"), opts.clone())
            .await
            .unwrap();
        let guest = Node::bind(SecretKey::generate(), &dir.join("b"), opts)
            .await
            .unwrap();
        let conn = guest
            .door
            .endpoint()
            .connect(host.door.endpoint().addr(), ALPN)
            .await
            .unwrap();
        (host, guest, conn)
    }

    /// Knock with a hello of another protocol version and read the answer.
    async fn knock_with_old_version(conn: &Connection) -> peerdesk_proto::ControlMessage {
        use peerdesk_proto::{ControlMessage, PROTOCOL_VERSION};
        let (mut send, mut recv) = conn.open_bi().await.unwrap();
        let hello = ControlMessage::Hello {
            protocol_version: PROTOCOL_VERSION - 1,
            app_version: String::new(),
            requested: Permissions::FULL,
            name: None,
        };
        session::write_msg(&mut send, &hello).await.unwrap();
        let reply = session::read_msg(&mut recv).await.unwrap();
        // The host closes after the answer; its report comes after that.
        conn.closed().await;
        reply
    }

    #[tokio::test]
    async fn incompatible_request_is_refused_and_reported() {
        use peerdesk_proto::{ControlMessage, RejectReason};
        let (host, guest, conn) = offline_pair("incompat").await;
        let reply = knock_with_old_version(&conn).await;
        assert_eq!(
            reply,
            ControlMessage::Rejected {
                reason: RejectReason::IncompatibleVersion
            }
        );
        let peer = tokio::time::timeout(Duration::from_secs(5), host.incompatible())
            .await
            .expect("no report");
        assert_eq!(peer, Some(guest.id()));
        host.close().await;
        guest.close().await;
    }

    #[tokio::test]
    async fn incompatible_request_is_silent_when_only_known_devices_may_ask() {
        use peerdesk_proto::{ControlMessage, RejectReason};
        let (host, guest, conn) = offline_pair("incompat-restricted").await;
        host.security().set_allowed(Some(Default::default()));
        let reply = knock_with_old_version(&conn).await;
        // Still the reason every old version can read.
        assert_eq!(
            reply,
            ControlMessage::Rejected {
                reason: RejectReason::IncompatibleVersion
            }
        );
        let report = tokio::time::timeout(Duration::from_millis(500), host.incompatible()).await;
        assert!(report.is_err(), "unexpected report: {report:?}");
        host.close().await;
        guest.close().await;
    }

    /// A full handshake between two relay-less nodes: (host, viewer, their sessions).
    async fn session_pair(tag: &str) -> (Node, Node, Session, Session) {
        let (host, guest, conn) = offline_pair(tag).await;
        let (viewer, hosted) = tokio::join!(
            session::client_handshake(conn, &guest.shared, None),
            async {
                let incoming = host.accept().await.expect("no request");
                incoming.accept(Permissions::FULL, None).await
            }
        );
        (host, guest, hosted.unwrap(), viewer.unwrap())
    }

    #[tokio::test]
    async fn side_requests_are_answered_and_refused() {
        use peerdesk_proto::SideRequest;
        let (host, guest, hosted, viewer) = session_pair("side").await;
        let asker = async {
            let ask = |seq| SideRequest::ClipboardImage { seq };
            let got = viewer.request(&ask(1), 1024).await.unwrap();
            assert_eq!(got, vec![7u8; 300]);
            // Too long for what the asker is willing to take.
            assert!(viewer.request(&ask(2), 100).await.is_err());
            // Refused.
            assert!(viewer.request(&ask(3), 1024).await.is_err());
        };
        let answerer = async {
            for _ in 0..3 {
                let incoming = hosted.accept_request().await.expect("closed");
                let SideRequest::ClipboardImage { seq } = incoming.request;
                match seq {
                    3 => incoming.refuse(),
                    _ => incoming.answer(&[7u8; 300]).await.unwrap(),
                }
            }
        };
        tokio::time::timeout(Duration::from_secs(20), async {
            tokio::join!(asker, answerer)
        })
        .await
        .expect("timed out");
        hosted.close();
        assert!(
            viewer
                .request(&SideRequest::ClipboardImage { seq: 4 }, 10)
                .await
                .is_err()
        );
        assert!(hosted.accept_request().await.is_none());
        host.close().await;
        guest.close().await;
    }

    /// A request that is too long or does not decode costs the peer only its
    /// own stream; the next request is still served.
    #[tokio::test]
    async fn bad_side_requests_are_skipped() {
        use peerdesk_proto::SideRequest;
        let (host, guest, hosted, viewer) = session_pair("side-bad").await;
        let junk = async {
            for body in [vec![0x7fu8; 4], vec![1u8; 200]] {
                let (mut send, mut recv) = viewer.conn.open_bi().await.unwrap();
                let len = u32::try_from(body.len()).unwrap().to_le_bytes();
                send.write_all(&len).await.unwrap();
                send.write_all(&body).await.unwrap();
                send.finish().unwrap();
                assert!(recv.read_to_end(10).await.is_err());
            }
            viewer
                .request(&SideRequest::ClipboardImage { seq: 9 }, 16)
                .await
                .unwrap()
        };
        let answerer = async {
            let incoming = hosted.accept_request().await.expect("closed");
            assert_eq!(incoming.request, SideRequest::ClipboardImage { seq: 9 });
            incoming.answer(b"png").await.unwrap();
        };
        let (got, ()) = tokio::time::timeout(Duration::from_secs(20), async {
            tokio::join!(junk, answerer)
        })
        .await
        .expect("timed out");
        assert_eq!(got, b"png");
        host.close().await;
        guest.close().await;
    }

    /// A port nobody holds right now.
    fn free_port() -> u16 {
        let socket = std::net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).unwrap();
        socket.local_addr().unwrap().port()
    }

    #[tokio::test]
    async fn fixed_port_is_used_and_given_back() {
        let dir = std::env::temp_dir().join(format!("peerdesk-port-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let port = free_port();
        let opts = NodeOptions {
            port,
            ..Default::default()
        };
        let node = Node::bind(SecretKey::generate(), &dir, opts.clone())
            .await
            .unwrap();
        assert_eq!(node.port(), Some(port));
        node.close().await;
        // Restarting the network: the old node lets go of the port when its
        // last handle goes, here a moment after closing. Binding waits.
        assert!(port_taken(port));
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(300)).await;
            drop(node);
        });
        let node = Node::bind(SecretKey::generate(), &dir, opts).await.unwrap();
        assert_eq!(node.port(), Some(port));
        node.close().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn taken_port_is_reported() {
        let dir = std::env::temp_dir().join(format!("peerdesk-taken-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let held = std::net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).unwrap();
        let port = held.local_addr().unwrap().port();
        let opts = NodeOptions {
            port,
            ..Default::default()
        };
        let err = Node::bind(SecretKey::generate(), &dir, opts)
            .await
            .err()
            .expect("bound a port another socket holds");
        assert_eq!(err.downcast_ref::<PortInUse>(), Some(&PortInUse(port)));
        // Private mode has no IP sockets, so the port does not matter.
        let opts = NodeOptions {
            port,
            private: true,
            ..Default::default()
        };
        let node = Node::bind(SecretKey::generate(), &dir, opts).await.unwrap();
        node.close().await;
        drop(held);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
