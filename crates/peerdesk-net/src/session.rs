use std::time::Duration;

use anyhow::{Context, Result, bail};
use iroh::endpoint::{Connection, RecvStream, SendStream};
use peerdesk_proto::{ControlMessage, PROTOCOL_VERSION, Permissions, RejectReason};
use tokio::sync::Mutex;

use crate::NodeId;

/// Upper bound for one control message; anything larger is a protocol error.
const MAX_FRAME: usize = 64 * 1024;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(30);

/// How traffic currently flows to the peer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathKind {
    /// Direct UDP (LAN, IPv6, port mapping or hole punching).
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

/// An established, handshaken peer session.
pub struct Session {
    conn: Connection,
    send: Mutex<SendStream>,
    recv: Mutex<RecvStream>,
    granted: Permissions,
}

impl Session {
    pub(crate) async fn client_handshake(conn: Connection) -> Result<Self> {
        let (mut send, mut recv) = conn.open_bi().await.context("open control stream")?;
        write_msg(
            &mut send,
            &ControlMessage::Hello {
                protocol_version: PROTOCOL_VERSION,
                app_version: env!("CARGO_PKG_VERSION").into(),
                requested: Permissions::FULL,
            },
        )
        .await?;

        // The host may be waiting for a human to click "accept".
        let reply = tokio::time::timeout(Duration::from_secs(120), read_msg(&mut recv))
            .await
            .context("peer did not answer the connection request")??;
        match reply {
            ControlMessage::Accepted { granted } => Ok(Self {
                conn,
                send: Mutex::new(send),
                recv: Mutex::new(recv),
                granted,
            }),
            ControlMessage::Rejected { reason } => bail!("connection rejected: {reason:?}"),
            other => bail!("unexpected handshake reply: {other:?}"),
        }
    }

    pub fn peer(&self) -> NodeId {
        self.conn.remote_id()
    }

    pub fn granted(&self) -> Permissions {
        self.granted
    }

    /// Currently selected network path and its RTT.
    pub fn path(&self) -> PathInfo {
        let paths = self.conn.paths();
        match paths.iter().find(|p| p.is_selected()) {
            Some(p) => PathInfo {
                kind: if p.is_relay() {
                    PathKind::Relay
                } else {
                    PathKind::Direct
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
        match read_msg(&mut recv).await {
            Ok(m) => Ok(Some(m)),
            Err(e) if is_closed(&e) => Ok(None),
            Err(e) => Err(e),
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

    pub fn close(&self) {
        self.conn.close(0u32.into(), b"bye");
    }

    /// Resolves when the connection is closed by either side.
    pub async fn closed(&self) {
        self.conn.closed().await;
    }
}

/// A peer that wants to connect; the host decides whether to accept.
pub struct IncomingSession {
    conn: Connection,
    send: SendStream,
    recv: RecvStream,
    pub app_version: String,
    pub requested: Permissions,
}

impl IncomingSession {
    pub(crate) async fn from_connection(conn: Connection) -> Result<Self> {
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
        } = hello
        else {
            bail!("expected hello, got {hello:?}");
        };
        let mut this = Self {
            conn,
            send,
            recv,
            app_version,
            requested,
        };
        if protocol_version != PROTOCOL_VERSION {
            this.reject(RejectReason::IncompatibleVersion).await;
            bail!("peer speaks protocol v{protocol_version}, we speak v{PROTOCOL_VERSION}");
        }
        Ok(this)
    }

    pub fn peer(&self) -> NodeId {
        self.conn.remote_id()
    }

    pub async fn accept(mut self, granted: Permissions) -> Result<Session> {
        write_msg(&mut self.send, &ControlMessage::Accepted { granted }).await?;
        Ok(Session {
            conn: self.conn,
            send: Mutex::new(self.send),
            recv: Mutex::new(self.recv),
            granted,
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

async fn write_msg(send: &mut SendStream, msg: &ControlMessage) -> Result<()> {
    let body = msg.encode()?;
    let len = u32::try_from(body.len()).context("message too large")?;
    send.write_all(&len.to_le_bytes()).await?;
    send.write_all(&body).await?;
    Ok(())
}

async fn read_msg(recv: &mut RecvStream) -> Result<ControlMessage> {
    let mut len = [0u8; 4];
    recv.read_exact(&mut len).await?;
    let len = u32::from_le_bytes(len) as usize;
    if len > MAX_FRAME {
        bail!("control frame too large: {len} bytes");
    }
    let mut body = vec![0u8; len];
    recv.read_exact(&mut body).await?;
    Ok(ControlMessage::decode(&body)?)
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
