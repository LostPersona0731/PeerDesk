use std::{
    net::IpAddr,
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use iroh::{
    EndpointAddr, TransportAddr,
    endpoint::{Connection, LocalTransportAddr, RecvStream, SendStream},
};
use peerdesk_proto::{
    ControlMessage, MAX_SIDE_REQUEST, PROTOCOL_VERSION, Permissions, RejectReason, SESSION_ALPN,
    SessionTicket, SideRequest, clean_name,
};
use tokio::sync::{Mutex, oneshot};

use crate::{JoinedConn, NodeId, PendingTicket, Shared, TICKET_TTL};

/// Upper bound for one control message; anything larger is a protocol error.
const MAX_FRAME: usize = 64 * 1024;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(30);
/// How long a peer has to send the request on a side stream it opened.
const SIDE_REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
/// The host may be waiting for a human to click "accept". Public so that the
/// host can drop a request a little after the requester stopped waiting for it.
pub const APPROVAL_TIMEOUT: Duration = Duration::from_secs(120);

/// The host refused the connection request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("connection rejected: {0:?}")]
pub struct Rejected(pub RejectReason);

/// How traffic currently flows to the peer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathKind {
    /// Direct UDP within the local network (see [`is_local_path`]).
    Local,
    /// Direct UDP over the internet (IPv6, port mapping or hole punching).
    Direct,
    /// Through a relay server (still end-to-end encrypted).
    Relay,
    /// No path selected yet.
    Unknown,
}

#[derive(Debug, Clone, Copy)]
pub struct PathInfo {
    pub kind: PathKind,
    pub rtt: Option<Duration>,
}

/// An approved peer session, running on the session endpoints.
pub struct Session {
    pub(crate) conn: Connection,
    send: Mutex<SendStream>,
    recv: Mutex<RecvStream>,
    granted: std::sync::Mutex<Permissions>,
    peer: NodeId,
    peer_name: Option<String>,
    peer_version: Option<String>,
}

/// Viewer side: knock on the doorbell, then move to the host's session endpoint.
pub(crate) async fn client_handshake(
    door: Connection,
    shared: &Arc<Shared>,
    name: Option<String>,
) -> Result<Session> {
    let peer = door.remote_id();
    let (mut send, mut recv) = door.open_bi().await.context("open control stream")?;
    write_msg(
        &mut send,
        &ControlMessage::Hello {
            protocol_version: PROTOCOL_VERSION,
            app_version: peerdesk_proto::hello_version(env!("CARGO_PKG_VERSION")),
            requested: Permissions::FULL,
            name,
        },
    )
    .await?;

    let reply = tokio::time::timeout(APPROVAL_TIMEOUT, read_msg(&mut recv))
        .await
        .context("peer did not answer the connection request")?
        .context("peer closed the connection request")?;
    let (granted, ticket, peer_name) = match reply {
        ControlMessage::Accepted {
            granted,
            ticket,
            name,
        } => (granted, ticket, name.as_deref().and_then(clean_name)),
        ControlMessage::Rejected { reason } => return Err(Rejected(reason).into()),
        other => bail!("unexpected handshake reply: {other:?}"),
    };

    let host_addr: EndpointAddr =
        postcard::from_bytes(&ticket.addr).context("invalid session address")?;
    shared.remember(host_addr.clone());
    let conn = shared
        .session_ep
        .connect(host_addr, SESSION_ALPN)
        .await
        .context("could not reach the host's session endpoint")?;
    let (mut send, mut recv) = conn.open_bi().await.context("open session stream")?;
    write_msg(
        &mut send,
        &ControlMessage::Join {
            token: ticket.token,
            addr: postcard::to_stdvec(&shared.session_ep.addr())?,
        },
    )
    .await?;
    match tokio::time::timeout(HANDSHAKE_TIMEOUT, read_msg(&mut recv))
        .await
        .context("host did not confirm the session")??
    {
        ControlMessage::Joined => {}
        ControlMessage::Rejected { reason } => return Err(Rejected(reason).into()),
        other => bail!("unexpected join reply: {other:?}"),
    }
    door.close(0u32.into(), b"moved to session");
    Ok(Session {
        conn,
        send: Mutex::new(send),
        recv: Mutex::new(recv),
        granted: std::sync::Mutex::new(granted),
        peer,
        peer_name,
        peer_version: None,
    })
}

/// Host side, session endpoint: check the ticket and hand the connection to
/// the waiting [`IncomingSession::accept`].
pub(crate) async fn accept_join(conn: Connection, shared: &Shared) -> Result<()> {
    let (mut send, mut recv) = tokio::time::timeout(HANDSHAKE_TIMEOUT, conn.accept_bi())
        .await
        .context("no session stream")??;
    let msg = tokio::time::timeout(HANDSHAKE_TIMEOUT, read_msg(&mut recv))
        .await
        .context("no join message")??;
    let ControlMessage::Join { token, addr } = msg else {
        conn.close(2u32.into(), b"protocol");
        bail!("expected join, got {msg:?}");
    };
    let pending = shared.tickets.lock().unwrap().remove(&token);
    let Some(pending) = pending.filter(|p| p.expires > Instant::now()) else {
        let _ = write_msg(
            &mut send,
            &ControlMessage::Rejected {
                reason: RejectReason::InvalidTicket,
            },
        )
        .await;
        let _ = send.finish();
        let _ = tokio::time::timeout(Duration::from_secs(2), conn.closed()).await;
        conn.close(1u32.into(), b"invalid ticket");
        bail!("invalid or expired ticket");
    };
    // Lets file transfers dial the peer back; ignore addresses for other keys.
    if let Ok(addr) = postcard::from_bytes::<EndpointAddr>(&addr)
        && addr.id == conn.remote_id()
    {
        shared.remember(addr);
    }
    write_msg(&mut send, &ControlMessage::Joined).await?;
    if pending.tx.send(JoinedConn { conn, send, recv }).is_err() {
        bail!("host stopped waiting for the session");
    }
    Ok(())
}

impl Session {
    /// The peer's permanent PeerDesk ID.
    pub fn peer(&self) -> NodeId {
        self.peer
    }

    /// The device name the peer introduced itself with (already cleaned).
    pub fn peer_name(&self) -> Option<&str> {
        self.peer_name.as_deref()
    }

    /// The viewer's PeerDesk version, on the host side; a host does not tell.
    pub fn peer_version(&self) -> Option<&str> {
        self.peer_version.as_deref()
    }

    /// The peer's session endpoint ID: what file transfers are keyed on.
    pub fn remote(&self) -> NodeId {
        self.conn.remote_id()
    }

    pub fn granted(&self) -> Permissions {
        *self.granted.lock().unwrap()
    }

    /// Change the permissions for the rest of the session. The host enforces
    /// them; the viewer mirrors what the host announced.
    pub fn set_granted(&self, granted: Permissions) {
        *self.granted.lock().unwrap() = granted;
    }

    /// Currently selected network path and its RTT.
    pub fn path(&self) -> PathInfo {
        let paths = self.conn.paths();
        match paths.iter().find(|p| p.is_selected()) {
            Some(p) => PathInfo {
                kind: match p.remote_addr() {
                    TransportAddr::Relay(_) => PathKind::Relay,
                    TransportAddr::Ip(remote) => {
                        let local = match p.local_addr() {
                            LocalTransportAddr::Ip(ip) => *ip,
                            _ => None,
                        };
                        if is_local_path(local, remote.ip()) {
                            PathKind::Local
                        } else {
                            PathKind::Direct
                        }
                    }
                    _ => PathKind::Direct,
                },
                rtt: Some(p.rtt()),
            },
            None => PathInfo {
                kind: PathKind::Unknown,
                rtt: None,
            },
        }
    }

    pub async fn send(&self, msg: &ControlMessage) -> Result<()> {
        write_msg(&mut *self.send.lock().await, msg).await
    }

    /// Next control message, or `None` when the peer closed the session.
    pub async fn recv(&self) -> Result<Option<ControlMessage>> {
        let mut recv = self.recv.lock().await;
        loop {
            match read_frame(&mut recv).await {
                // A kind of message this version does not know is skipped, so
                // newer peers can send new messages without breaking the session.
                Ok(body) => {
                    if let Some(m) = decode_known(&body) {
                        return Ok(Some(m));
                    }
                }
                Err(e) if is_closed(&e) => return Ok(None),
                Err(e) => return Err(e),
            }
        }
    }

    /// Send one video frame (already framed by `VideoFrameHeader::encode_with`)
    /// on its own unidirectional stream. Streams are read in the order they were
    /// opened, which keeps H.264 reference frames in order.
    pub async fn send_uni(&self, bytes: &[u8]) -> Result<()> {
        let mut s = self.conn.open_uni().await.context("open video stream")?;
        s.write_all(bytes).await?;
        s.finish()?;
        Ok(())
    }

    /// Next incoming unidirectional stream, read fully (bounded by `max`).
    /// `None` when the connection is closed.
    pub async fn recv_uni(&self, max: usize) -> Result<Option<Vec<u8>>> {
        let mut s = match self.conn.accept_uni().await {
            Ok(s) => s,
            Err(_) => return Ok(None),
        };
        Ok(Some(s.read_to_end(max).await?))
    }

    /// Ask the peer for something on a side stream of its own, so the bytes
    /// cannot hold up control messages or video. Returns the answer, at most
    /// `max` bytes (more is an error); a refused request is an error too.
    /// There is no timeout in here: the caller sets one.
    pub async fn request(&self, request: &SideRequest, max: usize) -> Result<Vec<u8>> {
        let (mut send, mut recv) = self.conn.open_bi().await.context("open side stream")?;
        write_msg_bytes(&mut send, &request.encode()?).await?;
        send.finish()?;
        recv.read_to_end(max)
            .await
            .context("peer refused the request or sent too much")
    }

    /// Next request the peer opened a side stream for. A stream whose request
    /// is too long, late or does not decode is reset and skipped. `None` once
    /// the connection is closed.
    pub async fn accept_request(&self) -> Option<IncomingRequest> {
        loop {
            let (mut send, mut recv) = self.conn.accept_bi().await.ok()?;
            match tokio::time::timeout(SIDE_REQUEST_TIMEOUT, read_side_request(&mut recv)).await {
                Ok(Ok(request)) => {
                    return Some(IncomingRequest {
                        request,
                        send,
                        _recv: recv,
                    });
                }
                other => {
                    tracing::debug!("dropped a side stream: {:?}", other.err());
                    let _ = send.reset(1u32.into());
                    let _ = recv.stop(1u32.into());
                }
            }
        }
    }

    /// Send an unreliable datagram (audio). Dropped silently when the path is
    /// congested or the datagram does not fit.
    pub fn send_datagram(&self, data: Vec<u8>) -> Result<()> {
        self.conn
            .send_datagram(bytes::Bytes::from(data))
            .context("send datagram")
    }

    /// Next datagram; `None` once the connection is closed.
    pub async fn recv_datagram(&self) -> Option<Vec<u8>> {
        self.conn.read_datagram().await.ok().map(|b| b.to_vec())
    }

    pub fn close(&self) {
        self.conn.close(0u32.into(), b"bye");
    }

    /// Resolves when the connection is closed by either side.
    pub async fn closed(&self) {
        self.conn.closed().await;
    }
}

/// A request the peer made on a side stream; see [`Session::accept_request`].
pub struct IncomingRequest {
    pub request: SideRequest,
    send: SendStream,
    /// Kept so the stream stays open until we answer.
    _recv: RecvStream,
}

impl IncomingRequest {
    /// Send the bytes and end the stream. Side streams yield to control
    /// messages and video while they are busy.
    pub async fn answer(mut self, bytes: &[u8]) -> Result<()> {
        let _ = self.send.set_priority(-1);
        self.send.write_all(bytes).await?;
        self.send.finish()?;
        Ok(())
    }

    /// Say no: the stream is reset, so the asker's [`Session::request`] fails.
    pub fn refuse(mut self) {
        let _ = self.send.reset(1u32.into());
    }
}

/// A connection request that passed the version and allow-list checks; the
/// host user decides whether to accept. Still relay-only at this point.
pub struct IncomingSession {
    conn: Connection,
    send: SendStream,
    /// Kept so the stream stays open until we answer.
    _recv: RecvStream,
    shared: Arc<Shared>,
    pub app_version: String,
    pub requested: Permissions,
    /// The requester's device name (cleaned), if it told us.
    pub name: Option<String>,
}

/// What came of a knock on the doorbell.
pub(crate) enum Knock {
    /// Passed the automatic checks; the host user decides.
    Ready(Box<IncomingSession>),
    /// Refused because the protocol versions differ, and the request would
    /// otherwise have been put to the user: the app may want to say so.
    Incompatible,
    /// Refused, and nobody needs to hear about it.
    Refused,
}

impl IncomingSession {
    /// Read the hello and run the automatic checks.
    pub(crate) async fn handshake(conn: Connection, shared: Arc<Shared>) -> Result<Knock> {
        let (send, mut recv) = tokio::time::timeout(HANDSHAKE_TIMEOUT, conn.accept_bi())
            .await
            .context("peer did not open control stream")??;
        let hello = tokio::time::timeout(HANDSHAKE_TIMEOUT, read_msg(&mut recv))
            .await
            .context("peer did not send hello")??;
        let ControlMessage::Hello {
            protocol_version,
            app_version,
            requested,
            name,
        } = hello
        else {
            bail!("expected hello, got {hello:?}");
        };
        let peer = conn.remote_id();
        let mut this = Self {
            conn,
            send,
            _recv: recv,
            shared,
            app_version,
            requested,
            name: name.as_deref().and_then(clean_name),
        };
        if protocol_version != PROTOCOL_VERSION {
            this.reject(RejectReason::IncompatibleVersion).await;
            tracing::info!(
                "{} speaks protocol v{protocol_version}, we speak v{PROTOCOL_VERSION}",
                peer.fmt_short()
            );
            // Every old version can decode this reason, so it is answered
            // before anything else. The app only hears about requests that
            // would have reached the user (a passed check also counts toward
            // the rate limit, which bounds these reports).
            let report = this.shared.security.check(peer).is_ok();
            return Ok(if report {
                Knock::Incompatible
            } else {
                Knock::Refused
            });
        }
        if let Err(reason) = this.shared.security.check(peer) {
            tracing::info!("refused {}: {reason:?}", peer.fmt_short());
            this.reject(reason).await;
            return Ok(Knock::Refused);
        }
        Ok(Knock::Ready(Box::new(this)))
    }

    /// The requesting peer's permanent PeerDesk ID.
    pub fn peer(&self) -> NodeId {
        self.conn.remote_id()
    }

    /// Resolves when the request connection closes: the requester gave up
    /// (cancelled, timed out, quit) or we answered it.
    pub fn closed(&self) -> impl std::future::Future<Output = ()> + Send + 'static {
        let conn = self.conn.clone();
        async move {
            conn.closed().await;
        }
    }

    /// Approve: send a ticket for the session endpoint (and our device name,
    /// `None` = stay unnamed) and wait for the peer to arrive there. Only now
    /// does the peer learn how to reach us directly.
    pub async fn accept(mut self, granted: Permissions, name: Option<String>) -> Result<Session> {
        let shared = self.shared.clone();
        // Give the session endpoint a moment to know its relay and addresses.
        let _ = tokio::time::timeout(Duration::from_secs(5), shared.session_ep.online()).await;

        let mut token = [0u8; 32];
        getrandom::fill(&mut token).map_err(|e| anyhow::anyhow!("random: {e}"))?;
        let (tx, mut rx) = oneshot::channel();
        {
            let mut tickets = shared.tickets.lock().unwrap();
            let now = Instant::now();
            tickets.retain(|_, p| p.expires > now);
            tickets.insert(
                token,
                PendingTicket {
                    expires: now + TICKET_TTL,
                    tx,
                },
            );
        }
        let ticket = SessionTicket {
            addr: postcard::to_stdvec(&shared.session_ep.addr())?,
            token,
        };
        write_msg(
            &mut self.send,
            &ControlMessage::Accepted {
                granted,
                ticket,
                name,
            },
        )
        .await?;

        let joined = tokio::select! {
            biased;
            r = &mut rx => r.ok(),
            _ = tokio::time::sleep(TICKET_TTL) => None,
            // The peer drops the doorbell connection as soon as it has joined,
            // which can race the hand-over below.
            _ = self.conn.closed() => tokio::time::timeout(Duration::from_secs(5), &mut rx)
                .await
                .ok()
                .and_then(Result::ok),
        };
        shared.tickets.lock().unwrap().remove(&token);
        let Some(JoinedConn { conn, send, recv }) = joined else {
            self.conn.close(1u32.into(), b"no session");
            bail!("peer did not join the session");
        };
        let peer = self.conn.remote_id();
        self.conn.close(0u32.into(), b"moved to session");
        Ok(Session {
            conn,
            send: Mutex::new(send),
            recv: Mutex::new(recv),
            granted: std::sync::Mutex::new(granted),
            peer,
            peer_name: self.name.take(),
            peer_version: Some(std::mem::take(&mut self.app_version)),
        })
    }

    pub async fn reject(&mut self, reason: RejectReason) {
        let _ = write_msg(&mut self.send, &ControlMessage::Rejected { reason }).await;
        let _ = self.send.finish();
        // Give the frame a moment to leave before tearing the connection down.
        let _ = tokio::time::timeout(Duration::from_secs(2), self.conn.closed()).await;
        self.conn.close(1u32.into(), b"rejected");
    }
}

pub(crate) async fn write_msg(send: &mut SendStream, msg: &ControlMessage) -> Result<()> {
    write_msg_bytes(send, &msg.encode()?).await
}

/// One length-prefixed frame from an already encoded body.
async fn write_msg_bytes(send: &mut SendStream, body: &[u8]) -> Result<()> {
    let len = u32::try_from(body.len()).context("message too large")?;
    send.write_all(&len.to_le_bytes()).await?;
    send.write_all(body).await?;
    Ok(())
}

/// The request at the start of a side stream, bounded by [`MAX_SIDE_REQUEST`].
async fn read_side_request(recv: &mut RecvStream) -> Result<SideRequest> {
    let mut len = [0u8; 4];
    recv.read_exact(&mut len).await?;
    let len = u32::from_le_bytes(len) as usize;
    if len > MAX_SIDE_REQUEST {
        bail!("side request too long: {len} bytes");
    }
    let mut body = vec![0u8; len];
    recv.read_exact(&mut body).await?;
    Ok(SideRequest::decode(&body)?)
}

/// Handshake messages: anything that does not decode is an error.
pub(crate) async fn read_msg(recv: &mut RecvStream) -> Result<ControlMessage> {
    Ok(ControlMessage::decode(&read_frame(recv).await?)?)
}

/// Decode a complete frame; one that does not decode is logged and dropped.
fn decode_known(body: &[u8]) -> Option<ControlMessage> {
    match ControlMessage::decode(body) {
        Ok(m) => Some(m),
        Err(e) => {
            tracing::debug!("skipping control message of {} bytes: {e}", body.len());
            None
        }
    }
}

/// One length-prefixed frame, undecoded.
async fn read_frame(recv: &mut RecvStream) -> Result<Vec<u8>> {
    let mut len = [0u8; 4];
    recv.read_exact(&mut len).await?;
    let len = u32::from_le_bytes(len) as usize;
    if len > MAX_FRAME {
        bail!("control frame too large: {len} bytes");
    }
    let mut body = vec![0u8; len];
    recv.read_exact(&mut body).await?;
    Ok(body)
}

fn is_closed(err: &anyhow::Error) -> bool {
    use iroh::endpoint::ReadExactError;
    err.chain().any(|e| {
        matches!(
            e.downcast_ref::<ReadExactError>(),
            Some(ReadExactError::FinishedEarly(_))
        ) || e
            .downcast_ref::<iroh::endpoint::ConnectionError>()
            .is_some()
    })
}

/// Whether a direct path to `remote` stays inside the local network: the
/// peer has a private, link-local or loopback address, or a global IPv6
/// address on our own link (the same /64 as `local`, the address of ours the
/// path uses). The provider's carrier-grade NAT (100.64.0.0/10) is not local.
fn is_local_path(local: Option<IpAddr>, remote: IpAddr) -> bool {
    match remote.to_canonical() {
        IpAddr::V4(ip) => ip.is_private() || ip.is_link_local() || ip.is_loopback(),
        IpAddr::V6(ip) => {
            ip.is_unique_local()
                || ip.is_unicast_link_local()
                || ip.is_loopback()
                || matches!(
                    local.map(|l| l.to_canonical()),
                    Some(IpAddr::V6(l)) if l.segments()[..4] == ip.segments()[..4]
                )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_messages_are_skipped() {
        let known = ControlMessage::Clipboard("hi".into()).encode().unwrap();
        assert!(matches!(
            decode_known(&known),
            Some(ControlMessage::Clipboard(t)) if t == "hi"
        ));
        // A variant number no version has defined yet, and an empty frame.
        assert!(decode_known(&[0x7f, 1, 2, 3]).is_none());
        assert!(decode_known(&[]).is_none());
    }

    #[test]
    fn local_paths() {
        let ip = |s: &str| s.parse::<IpAddr>().unwrap();
        // Home network, link-local, this computer.
        for remote in [
            "192.168.1.20",
            "10.0.0.5",
            "172.16.3.4",
            "169.254.10.1",
            "127.0.0.1",
            "fd12:3456::1",
            "fe80::1",
            "::1",
            "::ffff:192.168.1.20",
        ] {
            assert!(is_local_path(None, ip(remote)), "{remote}");
        }
        // The internet, and the provider's carrier-grade NAT.
        for remote in [
            "203.0.113.7",
            "100.64.0.1",
            "172.32.0.1",
            "2001:db8:1:2::5",
            "::ffff:203.0.113.7",
        ] {
            assert!(!is_local_path(None, ip(remote)), "{remote}");
        }
        // A global IPv6 address is local when it is on our own link.
        let me = Some(ip("2001:db8:1:2::9"));
        assert!(is_local_path(me, ip("2001:db8:1:2::5")));
        assert!(!is_local_path(me, ip("2001:db8:1:3::5")));
        assert!(!is_local_path(
            Some(ip("192.168.1.9")),
            ip("2001:db8:1:2::5")
        ));
    }
}
