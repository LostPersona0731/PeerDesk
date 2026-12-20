//! Finding other PeerDesk devices on the local network.
//!
//! Every few seconds a device sends its ID and name to a multicast group (and
//! as a broadcast, for Wi-Fi that drops multicast); neither leaves the local
//! network. The announcement is signed with the key behind the ID, so nobody
//! can put a name to another device's ID. It only fills a list: connecting
//! still goes through the doorbell and needs the same approval.
//!
//! Announcing ties the ID to a local IP address, which the doorbell otherwise
//! never does, so a hidden device (private mode, incognito) only listens.

use std::{
    collections::HashMap,
    net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4},
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use iroh::{SecretKey, Signature};
use peerdesk_proto::clean_name;
use serde::{Deserialize, Serialize};
use socket2::{Domain, Protocol, SockRef, Socket, Type};
use tokio::net::UdpSocket;

use crate::NodeId;

const PORT: u16 = 47_815;
/// In the range kept for local use (239.255.0.0/16).
const GROUP: Ipv4Addr = Ipv4Addr::new(239, 255, 80, 68);
const MAGIC: &[u8] = b"PeerDesk-LAN-1\0";

/// How often to [`Lan::announce`].
pub const ANNOUNCE_EVERY: Duration = Duration::from_secs(4);
/// A device that stopped announcing is gone after this.
const GONE_AFTER: Duration = Duration::from_secs(14);
/// More than any home or office needs; keeps a flood from growing the list.
const MAX_DEVICES: usize = 64;

/// A PeerDesk device on the local network.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LanDevice {
    pub id: NodeId,
    /// Its name (cleaned), if it has one.
    pub name: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct Announcement {
    id: [u8; 32],
    name: Option<String>,
}

fn encode(key: &SecretKey, name: Option<&str>) -> Result<Vec<u8>> {
    let mut out = MAGIC.to_vec();
    out.extend(postcard::to_stdvec(&Announcement {
        id: *key.public().as_bytes(),
        name: name.map(str::to_string),
    })?);
    let signature = key.sign(&out);
    out.extend_from_slice(&signature.to_bytes());
    Ok(out)
}

fn decode(packet: &[u8]) -> Option<LanDevice> {
    let (signed, signature) = packet.split_last_chunk::<64>()?;
    let body: Announcement = postcard::from_bytes(signed.strip_prefix(MAGIC)?).ok()?;
    let id = NodeId::from_bytes(&body.id).ok()?;
    id.verify(signed, &Signature::from_bytes(signature)).ok()?;
    Some(LanDevice {
        id,
        name: body.name.as_deref().and_then(clean_name),
    })
}

/// The devices heard lately.
#[derive(Default)]
struct Seen(HashMap<NodeId, (Option<String>, Instant)>);

impl Seen {
    /// Returns whether the list changed.
    fn heard(&mut self, device: LanDevice, now: Instant) -> bool {
        if let Some((name, at)) = self.0.get_mut(&device.id) {
            *at = now;
            let changed = *name != device.name;
            *name = device.name;
            return changed;
        }
        if self.0.len() >= MAX_DEVICES {
            return false;
        }
        self.0.insert(device.id, (device.name, now));
        true
    }

    fn expire(&mut self, now: Instant) -> bool {
        let before = self.0.len();
        self.0.retain(|_, (_, at)| now - *at < GONE_AFTER);
        self.0.len() != before
    }

    /// By name, so the list does not jump around.
    fn list(&self) -> Vec<LanDevice> {
        let mut list: Vec<_> = self
            .0
            .iter()
            .map(|(id, (name, _))| LanDevice {
                id: *id,
                name: name.clone(),
            })
            .collect();
        list.sort_by_key(|d| (d.name.is_none(), d.name.clone(), *d.id.as_bytes()));
        list
    }
}

/// Listens for other devices, and announces this one when asked to.
pub struct Lan {
    socket: UdpSocket,
    me: NodeId,
    seen: Seen,
    joined: Vec<Ipv4Addr>,
}

impl Lan {
    pub fn bind(me: NodeId) -> Result<Self> {
        let socket = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
        // Two copies on one computer (another user's, a test one) share the port.
        socket.set_reuse_address(true)?;
        socket.set_broadcast(true)?;
        socket.set_multicast_ttl_v4(1)?;
        socket.set_nonblocking(true)?;
        socket
            .bind(&SocketAddr::from((Ipv4Addr::UNSPECIFIED, PORT)).into())
            .context("local network discovery port")?;
        Ok(Self {
            socket: UdpSocket::from_std(socket.into())?,
            me,
            seen: Seen::default(),
            joined: Vec::new(),
        })
    }

    /// Listen on these addresses of ours; networks come and go.
    pub fn listen_on(&mut self, ours: &[Ipv4Addr]) {
        self.joined.retain(|ip| ours.contains(ip));
        for ip in ours {
            if !self.joined.contains(ip) {
                // Fails when still joined from before: just as good.
                let _ = self.socket.join_multicast_v4(GROUP, *ip);
                self.joined.push(*ip);
            }
        }
    }

    /// Tell the networks listened on that we are here.
    pub async fn announce(&self, key: &SecretKey, name: Option<&str>) -> Result<()> {
        let packet = encode(key, name)?;
        for ip in &self.joined {
            let _ = SockRef::from(&self.socket).set_multicast_if_v4(ip);
            let _ = self.socket.send_to(&packet, (GROUP, PORT)).await;
        }
        let everyone = SocketAddrV4::new(Ipv4Addr::BROADCAST, PORT);
        let _ = self.socket.send_to(&packet, everyone).await;
        Ok(())
    }

    /// Wait for an announcement. `Some`: the list changed.
    /// Safe to drop and call again.
    pub async fn changed(&mut self) -> Option<Vec<LanDevice>> {
        let mut buf = [0u8; 1024];
        let (len, from) = match self.socket.recv_from(&mut buf).await {
            Ok(got) => got,
            // Windows reports an earlier send nobody took here, or a packet
            // too big for us. Not a reason to spin.
            Err(_) => {
                tokio::time::sleep(Duration::from_millis(50)).await;
                return None;
            }
        };
        if !is_lan(from.ip()) {
            return None;
        }
        let device = decode(&buf[..len]).filter(|d| d.id != self.me)?;
        self.seen
            .heard(device, Instant::now())
            .then(|| self.seen.list())
    }

    /// Drop the devices not heard for a while. `Some`: the list changed.
    pub fn expire(&mut self) -> Option<Vec<LanDevice>> {
        self.seen.expire(Instant::now()).then(|| self.seen.list())
    }
}

/// An address that only exists inside a local network.
pub(crate) fn is_lan(ip: IpAddr) -> bool {
    matches!(ip, IpAddr::V4(ip) if ip.is_private() || ip.is_link_local() || ip.is_loopback())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn announcements_are_signed() {
        let key = SecretKey::generate();
        let packet = encode(&key, Some("Ofis\u{202E} PC")).unwrap();
        let device = decode(&packet).unwrap();
        assert_eq!(device.id, key.public());
        assert_eq!(device.name.as_deref(), Some("Ofis PC"));

        // Another name for the same ID, or the ID swapped: refused.
        let mut forged = packet.clone();
        forged[MAGIC.len() + 34] ^= 1;
        assert_eq!(decode(&forged), None);
        let other = encode(&SecretKey::generate(), None).unwrap();
        let mut swapped = packet.clone();
        swapped[MAGIC.len()..MAGIC.len() + 32]
            .copy_from_slice(&other[MAGIC.len()..MAGIC.len() + 32]);
        assert_eq!(decode(&swapped), None);
        for junk in [
            &b""[..],
            b"x",
            &[0; 64],
            &[0; 200],
            &packet[..packet.len() - 1],
        ] {
            assert_eq!(decode(junk), None);
        }
    }

    #[test]
    fn the_list_changes_only_with_the_devices() {
        let now = Instant::now();
        let id = SecretKey::generate().public();
        let device = |name: &str| LanDevice {
            id,
            name: Some(name.into()),
        };
        let mut seen = Seen::default();
        assert!(seen.heard(device("a"), now));
        assert!(!seen.heard(device("a"), now + ANNOUNCE_EVERY));
        assert!(seen.heard(device("b"), now + ANNOUNCE_EVERY));
        // One announcement may get lost without the device vanishing.
        assert!(!seen.expire(now + ANNOUNCE_EVERY * 3));
        assert!(seen.expire(now + ANNOUNCE_EVERY + GONE_AFTER));
        assert!(seen.list().is_empty());
        for _ in 0..200 {
            seen.heard(
                LanDevice {
                    id: SecretKey::generate().public(),
                    name: None,
                },
                now,
            );
        }
        assert_eq!(seen.list().len(), MAX_DEVICES);
    }

    /// Two devices on this computer find each other.
    #[tokio::test]
    async fn devices_find_each_other() {
        let (a, b) = (SecretKey::generate(), SecretKey::generate());
        let mut here = Lan::bind(a.public()).unwrap();
        let mut there = Lan::bind(b.public()).unwrap();
        here.listen_on(&[Ipv4Addr::LOCALHOST]);
        there.listen_on(&[Ipv4Addr::LOCALHOST]);
        let found = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                there.announce(&b, Some("B")).await.unwrap();
                here.announce(&a, Some("A")).await.unwrap();
                let wait = tokio::time::sleep(Duration::from_millis(200));
                tokio::select! {
                    Some(list) = here.changed() => {
                        // A real PeerDesk on this network may show up too.
                        if let Some(d) = list.into_iter().find(|d| d.id == b.public()) {
                            break d;
                        }
                    }
                    () = wait => {}
                }
            }
        })
        .await
        .expect("not found");
        assert_eq!(found.name.as_deref(), Some("B"));
    }
}
