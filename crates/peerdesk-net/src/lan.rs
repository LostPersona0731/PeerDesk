//! Finding other PeerDesk devices on the local network.
//!
//! Every few seconds a device sends its ID and name to a multicast group (and
//! to its network's broadcast address, for Wi-Fi that drops multicast);
//! neither leaves the local network. The announcement is signed with the key
//! behind the ID, so nobody can put a name to another device's ID. It only
//! fills a list: connecting still goes through the doorbell and needs the same
//! approval.
//!
//! Announcing ties the ID to a local IP address, which the doorbell otherwise
//! never does, so a hidden device (private mode, incognito) only listens. And
//! all of it happens only on networks the person marked as private in
//! Windows (see [`private_interfaces`]): at home or in the office, not in a
//! café, where everyone on the Wi-Fi would learn that this device is there.
//!
//! What arrives is not trusted: only packets from one of those networks are
//! looked at, a fixed number between two announcements, and one sender cannot
//! fill the list.

use std::{
    collections::HashMap,
    net::{IpAddr, Ipv4Addr, SocketAddr},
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
/// Devices listed for one sender address. A computer has one, or a few with
/// several users or test copies; more is somebody filling the list.
const MAX_PER_ADDRESS: usize = 4;
/// Packets looked at between two announcements. Every device sends two each
/// time, so a full list makes half of this.
const MAX_PACKETS: u32 = 256;
/// Windows' error for a packet larger than the buffer it was read into.
const TOO_BIG: i32 = 10040;

/// An IPv4 address of ours and the network it is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Interface {
    pub addr: Ipv4Addr,
    pub prefix: u8,
}

impl Interface {
    /// This computer itself: for two copies on it, and the tests.
    pub const LOOPBACK: Self = Self {
        addr: Ipv4Addr::LOCALHOST,
        prefix: 8,
    };

    fn mask(&self) -> u32 {
        u32::MAX
            .checked_shl(32 - u32::from(self.prefix.min(32)))
            .unwrap_or(0)
    }

    /// Is `other` on this network, rather than reaching us from outside?
    fn contains(&self, other: Ipv4Addr) -> bool {
        u32::from(self.addr) & self.mask() == u32::from(other) & self.mask()
    }

    /// The address everyone on this network hears, and nobody outside it.
    pub(crate) fn broadcast(&self) -> Ipv4Addr {
        Ipv4Addr::from(u32::from(self.addr) | !self.mask())
    }
}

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

/// A device heard lately: its name, when, and from which address.
struct Heard {
    name: Option<String>,
    at: Instant,
    from: Ipv4Addr,
}

/// The devices heard lately.
#[derive(Default)]
struct Seen(HashMap<NodeId, Heard>);

impl Seen {
    /// Returns whether the list changed.
    fn heard(&mut self, device: LanDevice, from: Ipv4Addr, now: Instant) -> bool {
        if let Some(known) = self.0.get_mut(&device.id) {
            known.at = now;
            known.from = from;
            let changed = known.name != device.name;
            known.name = device.name;
            return changed;
        }
        // IDs cost nothing to make: without the second limit one sender
        // could take every place, and real devices would not get on the list.
        if self.0.len() >= MAX_DEVICES
            || self.0.values().filter(|h| h.from == from).count() >= MAX_PER_ADDRESS
        {
            return false;
        }
        self.0.insert(
            device.id,
            Heard {
                name: device.name,
                at: now,
                from,
            },
        );
        true
    }

    fn expire(&mut self, now: Instant) -> bool {
        let before = self.0.len();
        self.0.retain(|_, h| now - h.at < GONE_AFTER);
        self.0.len() != before
    }

    /// By name, so the list does not jump around.
    fn list(&self) -> Vec<LanDevice> {
        let mut list: Vec<_> = self
            .0
            .iter()
            .map(|(id, h)| LanDevice {
                id: *id,
                name: h.name.clone(),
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
    joined: Vec<Interface>,
    /// Packets still looked at before the next [`Self::expire`].
    budget: u32,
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
            budget: MAX_PACKETS,
        })
    }

    /// Listen on these networks of ours, and no others; they come and go.
    pub fn listen_on(&mut self, ours: &[Interface]) {
        let socket = &self.socket;
        self.joined.retain(|i| {
            let stays = ours.contains(i);
            if !stays {
                let _ = socket.leave_multicast_v4(GROUP, i.addr);
            }
            stays
        });
        for i in ours {
            if self.joined.contains(i) {
                continue;
            }
            // Noted only when it worked, so that it is tried again otherwise.
            // "In use": still joined from before, which is just as good.
            match self.socket.join_multicast_v4(GROUP, i.addr) {
                Ok(()) => self.joined.push(*i),
                Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => self.joined.push(*i),
                Err(e) => tracing::debug!("local network discovery on {}: {e}", i.addr),
            }
        }
    }

    /// Tell the networks listened on that we are here.
    pub async fn announce(&self, key: &SecretKey, name: Option<&str>) -> Result<()> {
        let packet = encode(key, name)?;
        for i in &self.joined {
            let _ = SockRef::from(&self.socket).set_multicast_if_v4(&i.addr);
            let _ = self.socket.send_to(&packet, (GROUP, PORT)).await;
            // For Wi-Fi that drops multicast. This network's own broadcast
            // address, not the one for every network (255.255.255.255):
            // that one goes out wherever Windows likes, a public network too.
            let _ = self.socket.send_to(&packet, (i.broadcast(), PORT)).await;
        }
        Ok(())
    }

    /// Wait for an announcement. `Some`: the list changed.
    /// Safe to drop and call again.
    pub async fn changed(&mut self) -> Option<Vec<LanDevice>> {
        if self.budget == 0 {
            // Enough for now: checking a signature costs, and a flood must
            // not keep the computer busy. The rest waits for the next round,
            // or is dropped by Windows.
            return std::future::pending().await;
        }
        let mut buf = [0u8; 1024];
        let got = self.socket.recv_from(&mut buf).await;
        self.budget -= 1;
        let (len, from) = match got {
            Ok(got) => got,
            // Too big to be an announcement: one packet not taken, no more.
            Err(e) if e.raw_os_error() == Some(TOO_BIG) => return None,
            // Windows reports an earlier send nobody took here. Not a reason
            // to spin.
            Err(_) => {
                tokio::time::sleep(Duration::from_millis(50)).await;
                return None;
            }
        };
        // Before anything is read from it: only from a network listened on.
        let IpAddr::V4(from) = from.ip() else {
            return None;
        };
        if !self.joined.iter().any(|i| i.contains(from)) {
            return None;
        }
        let device = decode(&buf[..len]).filter(|d| d.id != self.me)?;
        self.seen
            .heard(device, from, Instant::now())
            .then(|| self.seen.list())
    }

    /// The next round: drop the devices not heard for a while, and look at
    /// packets again. `Some`: the list changed.
    pub fn expire(&mut self) -> Option<Vec<LanDevice>> {
        self.budget = MAX_PACKETS;
        self.seen.expire(Instant::now()).then(|| self.seen.list())
    }
}

/// The networks this computer is on, as far as discovery goes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Networks {
    /// Our IPv4 addresses on connected networks that are marked as private in
    /// Windows.
    pub private: Vec<Interface>,
    /// Connected to the internet through a network that is not marked as
    /// private (Windows starts every new one that way).
    pub other: bool,
}

impl Networks {
    /// Online, but on no network where discovery may run: the person should
    /// be told why no device shows up.
    pub fn only_others(&self) -> bool {
        self.private.is_empty() && self.other
    }
}

/// Asks Windows each time (COM): call it off the async workers.
#[cfg(not(windows))]
pub fn networks() -> Networks {
    Networks::default()
}

/// Asks Windows each time (COM): call it off the async workers.
#[cfg(windows)]
pub fn networks() -> Networks {
    let (adapters, other) = match windows_networks::connected() {
        Ok(found) => found,
        Err(e) => {
            tracing::debug!("network categories: {e}");
            return Networks::default();
        }
    };
    let private = match adapters.is_empty() {
        true => Vec::new(),
        false => windows_networks::addresses(&adapters),
    };
    Networks { private, other }
}

/// [`Networks::private`] alone.
pub fn private_interfaces() -> Vec<Interface> {
    networks().private
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod windows_networks {
    use std::{net::Ipv4Addr, sync::OnceLock};

    use windows::Win32::{
        Foundation::{ERROR_BUFFER_OVERFLOW, ERROR_SUCCESS, S_OK},
        NetworkManagement::IpHelper::{
            GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST,
            GetAdaptersAddresses, IP_ADAPTER_ADDRESSES_LH,
        },
        Networking::{
            NetworkListManager::{
                INetworkListManager, NLM_NETWORK_CATEGORY_PRIVATE, NetworkListManager,
            },
            WinSock::{AF_INET, SOCKADDR_IN},
        },
        System::Com::{CLSCTX_ALL, CoCreateInstance, CoIncrementMTAUsage},
    };
    use windows::core::HRESULT;

    use super::Interface;

    /// Keeps the process's multithreaded COM apartment in being, for good.
    ///
    /// COM is not switched on and off around each question: when the thread
    /// asking is the only one that switched it on, switching it off takes the
    /// whole apartment down, and with it the COM objects of every thread
    /// that was relying on it without having said so (the network library
    /// watches the interfaces that way). They then crash with an access
    /// violation. One usage that is never given back keeps it up, and any
    /// thread may ask.
    fn keep_com() -> windows::core::Result<()> {
        static KEPT: OnceLock<HRESULT> = OnceLock::new();
        // SAFETY: no conditions; the cookie is never used to give it back.
        KEPT.get_or_init(|| match unsafe { CoIncrementMTAUsage() } {
            Ok(_) => S_OK,
            Err(e) => e.code(),
        })
        .ok()
    }

    /// IDs, as `{GUID}`, of adapters connected to a private network, and
    /// whether the internet is reached through one that is not private.
    pub fn connected() -> windows::core::Result<(Vec<String>, bool)> {
        keep_com()?;
        // SAFETY: COM is there for this thread, see `keep_com`.
        unsafe { list_connected() }
    }

    /// Does this thread still find COM without having switched it on?
    #[cfg(test)]
    pub fn com_is_up() -> bool {
        use windows::Win32::System::Com::{APTTYPE, APTTYPEQUALIFIER, CoGetApartmentType};
        let (mut kind, mut how) = (APTTYPE::default(), APTTYPEQUALIFIER::default());
        // SAFETY: both point at values of ours.
        unsafe { CoGetApartmentType(&mut kind, &mut how).is_ok() }
    }

    unsafe fn list_connected() -> windows::core::Result<(Vec<String>, bool)> {
        let mut found = Vec::new();
        let mut other = false;
        // SAFETY: called with COM in being (`keep_com`).
        unsafe {
            let manager: INetworkListManager =
                CoCreateInstance(&NetworkListManager, None, CLSCTX_ALL)?;
            let connections = manager.GetNetworkConnections()?;
            loop {
                let mut next = [None];
                let mut got = 0;
                connections.Next(&mut next, Some(&mut got))?;
                let [Some(connection)] = next else { break };
                // One that goes away while we look is not worth failing for.
                if !connection.IsConnected().is_ok_and(|c| c.as_bool()) {
                    continue;
                }
                let Ok(category) = connection.GetNetwork().and_then(|n| n.GetCategory()) else {
                    continue;
                };
                if category != NLM_NETWORK_CATEGORY_PRIVATE {
                    // Networks of virtual machines and the like have no
                    // internet, and are nothing to tell the person about.
                    other |= connection
                        .IsConnectedToInternet()
                        .is_ok_and(|c| c.as_bool());
                } else if let Ok(id) = connection.GetAdapterId() {
                    found.push(format!("{{{id:?}}}"));
                }
            }
        }
        Ok((found, other))
    }

    pub fn addresses(adapters: &[String]) -> Vec<Interface> {
        let mut found = Vec::new();
        let mut size: u32 = 16 * 1024;
        // SAFETY: the buffer is aligned for the structures and as large as
        // `size` says; the list is only walked while it lives.
        unsafe {
            for _ in 0..4 {
                let mut buf = vec![0u64; (size as usize).div_ceil(8)];
                let first = buf.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
                let result = GetAdaptersAddresses(
                    u32::from(AF_INET.0),
                    GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER,
                    None,
                    Some(first),
                    &mut size,
                );
                if result == ERROR_BUFFER_OVERFLOW.0 {
                    continue;
                }
                if result != ERROR_SUCCESS.0 {
                    break;
                }
                let mut adapter = first.cast_const();
                while let Some(a) = adapter.as_ref() {
                    adapter = a.Next;
                    let name = a.AdapterName.to_string().unwrap_or_default();
                    if !adapters.iter().any(|g| g.eq_ignore_ascii_case(&name)) {
                        continue;
                    }
                    let mut unicast = a.FirstUnicastAddress.cast_const();
                    while let Some(u) = unicast.as_ref() {
                        unicast = u.Next;
                        let Some(sa) = u.Address.lpSockaddr.as_ref() else {
                            continue;
                        };
                        if sa.sa_family != AF_INET {
                            continue;
                        }
                        let v4 = &*u.Address.lpSockaddr.cast::<SOCKADDR_IN>();
                        found.push(Interface {
                            addr: Ipv4Addr::from(u32::from_be(v4.sin_addr.S_un.S_addr)),
                            prefix: u.OnLinkPrefixLength,
                        });
                    }
                }
                break;
            }
        }
        found
    }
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
        let from = Ipv4Addr::new(192, 168, 1, 7);
        let mut seen = Seen::default();
        assert!(seen.heard(device("a"), from, now));
        assert!(!seen.heard(device("a"), from, now + ANNOUNCE_EVERY));
        assert!(seen.heard(device("b"), from, now + ANNOUNCE_EVERY));
        // One announcement may get lost without the device vanishing.
        assert!(!seen.expire(now + ANNOUNCE_EVERY * 3));
        assert!(seen.expire(now + ANNOUNCE_EVERY + GONE_AFTER));
        assert!(seen.list().is_empty());
        let stranger = || LanDevice {
            id: SecretKey::generate().public(),
            name: None,
        };
        // One sender does not fill the list...
        for _ in 0..200 {
            seen.heard(stranger(), from, now);
        }
        assert_eq!(seen.list().len(), MAX_PER_ADDRESS);
        // ...and many do not grow it without end.
        for i in 0..200u8 {
            seen.heard(stranger(), Ipv4Addr::new(192, 168, 2, i), now);
        }
        assert_eq!(seen.list().len(), MAX_DEVICES);
    }

    /// Asking Windows used to switch COM off again afterwards, under the
    /// feet of every other thread using it.
    #[cfg(windows)]
    #[test]
    fn asking_windows_leaves_com_up_for_the_other_threads() {
        std::thread::spawn(|| {
            let _ = private_interfaces();
        })
        .join()
        .unwrap();
        // A thread that never switched COM on itself.
        let up = std::thread::spawn(windows_networks::com_is_up)
            .join()
            .unwrap();
        assert!(up);
    }

    #[test]
    fn a_network_knows_its_neighbours() {
        let home = Interface {
            addr: Ipv4Addr::new(192, 168, 1, 20),
            prefix: 24,
        };
        assert!(home.contains(Ipv4Addr::new(192, 168, 1, 77)));
        assert!(!home.contains(Ipv4Addr::new(192, 168, 2, 77)));
        assert!(!home.contains(Ipv4Addr::new(10, 0, 0, 1)));
        assert_eq!(home.broadcast(), Ipv4Addr::new(192, 168, 1, 255));
        let wide = Interface {
            addr: Ipv4Addr::new(10, 1, 2, 3),
            prefix: 8,
        };
        assert_eq!(wide.broadcast(), Ipv4Addr::new(10, 255, 255, 255));
        assert!(Interface::LOOPBACK.contains(Ipv4Addr::LOCALHOST));
        // A prefix Windows should never give must not panic.
        let odd = Interface {
            addr: Ipv4Addr::new(10, 1, 2, 3),
            prefix: 0,
        };
        assert!(odd.contains(Ipv4Addr::new(8, 8, 8, 8)));
    }

    #[test]
    fn the_person_is_told_only_when_no_network_is_private() {
        let on = |private: &[Interface], other| Networks {
            private: private.to_vec(),
            other,
        };
        assert!(on(&[], true).only_others());
        // Offline, or on a private network beside the other one (a VPN, say).
        assert!(!on(&[], false).only_others());
        assert!(!on(&[Interface::LOOPBACK], true).only_others());
    }

    /// Packets are only looked at until the budget is used up, and again
    /// after the next round began.
    #[tokio::test]
    async fn a_flood_is_not_looked_at_for_ever() {
        let (a, b) = (SecretKey::generate(), SecretKey::generate());
        let mut here = Lan::bind(a.public()).unwrap();
        here.listen_on(&[Interface::LOOPBACK]);
        here.budget = 0;
        let sender = tokio::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let packet = encode(&b, Some("B")).unwrap();
        sender
            .send_to(&packet, (Ipv4Addr::LOCALHOST, PORT))
            .await
            .unwrap();
        let wait = Duration::from_millis(300);
        assert!(tokio::time::timeout(wait, here.changed()).await.is_err());
        assert_eq!(here.expire(), None);
        assert_eq!(here.budget, MAX_PACKETS);
    }

    /// Two devices on this computer find each other.
    #[tokio::test]
    async fn devices_find_each_other() {
        let (a, b) = (SecretKey::generate(), SecretKey::generate());
        let mut here = Lan::bind(a.public()).unwrap();
        let mut there = Lan::bind(b.public()).unwrap();
        here.listen_on(&[Interface::LOOPBACK]);
        there.listen_on(&[Interface::LOOPBACK]);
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
