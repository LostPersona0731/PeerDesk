//! Finding PeerDesk devices on the local network.
//!
//! A device whose user made it visible announces its ID and name every few
//! seconds over multicast; everybody else only listens and sends nothing.
//! This happens on networks Windows calls "private" and nowhere else. An
//! announcement is signed with the device's identity key, so an ID on the
//! list really belongs to whoever sent it; the name is only a claim. It
//! carries no address, and nothing here opens a connection: requests go
//! through the doorbell as always.

use std::{
    collections::HashMap,
    io,
    net::{Ipv4Addr, SocketAddr, SocketAddrV4},
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use iroh::{PublicKey, SecretKey, Signature};
use peerdesk_proto::clean_name;
use socket2::{Domain, Protocol, Socket, Type};
use tokio::{
    net::UdpSocket,
    sync::{mpsc, watch},
    task::JoinHandle,
};

use crate::{Node, NodeId};

const GROUP: Ipv4Addr = Ipv4Addr::new(239, 255, 80, 68);
const PORT: u16 = 47868;
/// How often visible devices announce themselves and networks are looked at.
const INTERVAL: Duration = Duration::from_secs(5);
/// A device not heard from for this long is gone.
const EXPIRY: Duration = Duration::from_secs(17);
/// Most devices kept, and most packets looked at per [`INTERVAL`].
const MAX_DEVICES: usize = 64;
const MAX_PACKETS: usize = 500;

/// Layout: magic, ID (32), signature (64), then the signed body: kind (1),
/// sender's clock in ms (8, little endian), name (UTF-8).
const MAGIC: &[u8; 6] = b"PDLAN1";
const HEADER: usize = 6 + 32 + 64;
const MAX_PACKET: usize = 512;
const HERE: u8 = 1;
const GONE: u8 = 2;

/// What is known about the local network right now.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LanState {
    /// Visible devices with the names they gave, sorted by name.
    pub devices: Vec<(NodeId, Option<String>)>,
    /// Connected to a network Windows calls private.
    pub private_network: bool,
    /// We are announcing ourselves on one.
    pub visible: bool,
}

#[derive(Clone)]
struct Me {
    key: SecretKey,
    name: Option<String>,
}

/// Listens for devices for as long as it lives.
pub struct Lan {
    me: watch::Sender<Option<Me>>,
    state: watch::Receiver<LanState>,
    task: JoinHandle<()>,
}

impl Lan {
    /// Start listening, invisible. Needs a Tokio runtime.
    pub fn start() -> Self {
        Self::start_on(Arc::new(private_interfaces))
    }

    fn start_on(interfaces: Arc<dyn Fn() -> Vec<Interface> + Send + Sync>) -> Self {
        let (me, me_rx) = watch::channel(None);
        let (state_tx, state) = watch::channel(LanState::default());
        let task = tokio::spawn(run(interfaces, me_rx, state_tx));
        Self { me, state, task }
    }

    /// Be visible as `node`, called `name`.
    pub fn show(&self, node: &Node, name: Option<String>) {
        self.show_as(node.door.endpoint().secret_key().clone(), name);
    }

    fn show_as(&self, key: SecretKey, name: Option<String>) {
        self.me.send_if_modified(|me| {
            let same = me
                .as_ref()
                .is_some_and(|m| m.key.public() == key.public() && m.name == name);
            if !same {
                *me = Some(Me { key, name });
            }
            !same
        });
    }

    /// Stop being visible, and tell the others so.
    pub fn hide(&self) {
        self.me.send_if_modified(|me| me.take().is_some());
    }

    /// The state now and, through `changed`, later.
    pub fn watch(&self) -> watch::Receiver<LanState> {
        self.state.clone()
    }
}

impl Drop for Lan {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// An IPv4 address of ours and its network.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Interface {
    addr: Ipv4Addr,
    prefix: u8,
}

impl Interface {
    /// Is `other` on this network, rather than reaching us from outside?
    fn contains(&self, other: Ipv4Addr) -> bool {
        let mask = u32::MAX
            .checked_shl(32 - u32::from(self.prefix.min(32)))
            .unwrap_or(0);
        u32::from(self.addr) & mask == u32::from(other) & mask
    }
}

struct Listener {
    socket: Arc<UdpSocket>,
    reader: JoinHandle<()>,
}

impl Listener {
    /// One socket per network, bound to our address there, so that nothing is
    /// received from or sent to any other.
    fn open(on: Interface, tx: mpsc::Sender<Vec<u8>>) -> io::Result<Self> {
        let socket = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
        // Other Windows users on this computer may run PeerDesk too.
        socket.set_reuse_address(true)?;
        socket.set_nonblocking(true)?;
        socket.bind(&SocketAddr::from((on.addr, PORT)).into())?;
        socket.join_multicast_v4(&GROUP, &on.addr)?;
        socket.set_multicast_if_v4(&on.addr)?;
        // Never past the first router.
        socket.set_multicast_ttl_v4(1)?;
        let socket = Arc::new(UdpSocket::from_std(socket.into())?);
        let from = socket.clone();
        let reader = tokio::spawn(async move {
            let mut buf = [0u8; MAX_PACKET];
            loop {
                match from.recv_from(&mut buf).await {
                    Ok((len, SocketAddr::V4(peer))) if on.contains(*peer.ip()) => {
                        // Full: dropped, it comes again in a few seconds.
                        let _ = tx.try_send(buf[..len].to_vec());
                    }
                    Ok(_) => {}
                    // Too long for the buffer, or the network went away.
                    Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
                }
            }
        });
        Ok(Self { socket, reader })
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.reader.abort();
    }
}

struct Found {
    name: Option<String>,
    clock: u64,
    seen: Instant,
}

/// The devices heard so far.
#[derive(Default)]
struct Devices(HashMap<NodeId, Found>);

impl Devices {
    fn hear(&mut self, packet: &[u8], now: Instant) {
        let Some((id, kind, clock, name)) = decode(packet) else {
            return;
        };
        // An old packet sent again by somebody else.
        if self.0.get(&id).is_some_and(|f| clock <= f.clock) {
            return;
        }
        if kind == GONE {
            self.0.remove(&id);
        } else if self.0.contains_key(&id) || self.0.len() < MAX_DEVICES {
            self.0.insert(
                id,
                Found {
                    name,
                    clock,
                    seen: now,
                },
            );
        }
    }

    fn expire(&mut self, now: Instant) {
        self.0.retain(|_, f| now.duration_since(f.seen) < EXPIRY);
    }

    fn list(&self, me: Option<NodeId>) -> Vec<(NodeId, Option<String>)> {
        let mut list: Vec<_> = self
            .0
            .iter()
            .filter(|(id, _)| Some(**id) != me)
            .map(|(id, f)| (*id, f.name.clone()))
            .collect();
        list.sort_by_cached_key(|(id, name)| {
            (
                name.is_none(),
                name.as_ref().map(|n| n.to_lowercase()),
                *id.as_bytes(),
            )
        });
        list
    }
}

fn encode(me: &Me, kind: u8, clock: u64) -> Vec<u8> {
    let mut body = vec![kind];
    body.extend_from_slice(&clock.to_le_bytes());
    body.extend_from_slice(me.name.as_deref().unwrap_or_default().as_bytes());
    let mut packet = MAGIC.to_vec();
    packet.extend_from_slice(me.key.public().as_bytes());
    packet.extend_from_slice(&me.key.sign(&signed(&body)).to_bytes());
    packet.extend_from_slice(&body);
    packet
}

/// What the signature covers; the magic keeps it from meaning anything else.
fn signed(body: &[u8]) -> Vec<u8> {
    [MAGIC.as_slice(), body].concat()
}

fn decode(packet: &[u8]) -> Option<(NodeId, u8, u64, Option<String>)> {
    let body = packet.get(HEADER..)?;
    if !packet.starts_with(MAGIC) || packet.len() >= MAX_PACKET {
        return None;
    }
    let (&kind, rest) = body.split_first()?;
    let (clock, name) = rest.split_first_chunk::<8>()?;
    if kind != HERE && kind != GONE {
        return None;
    }
    let name = std::str::from_utf8(name).ok()?;
    let id = PublicKey::from_bytes(packet[6..38].try_into().ok()?).ok()?;
    let signature = Signature::from_bytes(packet[38..HEADER].try_into().ok()?);
    id.verify(&signed(body), &signature).ok()?;
    Some((id, kind, u64::from_le_bytes(*clock), clean_name(name)))
}

async fn run(
    interfaces: Arc<dyn Fn() -> Vec<Interface> + Send + Sync>,
    mut me_rx: watch::Receiver<Option<Me>>,
    state: watch::Sender<LanState>,
) {
    let (tx, mut rx) = mpsc::channel::<Vec<u8>>(64);
    let mut listeners: HashMap<Interface, Listener> = HashMap::new();
    let mut devices = Devices::default();
    let mut me: Option<Me> = None;
    let mut last_clock = 0;
    let mut packets = 0;
    let mut tick = tokio::time::interval(INTERVAL);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        let announce = tokio::select! {
            _ = tick.tick() => {
                packets = 0;
                true
            }
            changed = me_rx.changed() => {
                if changed.is_err() {
                    return;
                }
                true
            }
            Some(packet) = rx.recv() => {
                packets += 1;
                if packets <= MAX_PACKETS {
                    devices.hear(&packet, Instant::now());
                }
                false
            }
        };
        if announce {
            // Looked at again before every announcement: the computer may have
            // moved from home to a café since the last one.
            let look = interfaces.clone();
            let now = tokio::task::spawn_blocking(move || look())
                .await
                .unwrap_or_default();
            listeners.retain(|i, l| now.contains(i) && !l.reader.is_finished());
            for i in now {
                if listeners.contains_key(&i) {
                    continue;
                }
                match Listener::open(i, tx.clone()) {
                    Ok(l) => {
                        listeners.insert(i, l);
                    }
                    Err(e) => tracing::debug!("local network discovery: {e}"),
                }
            }

            let clock = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as u64)
                .max(last_clock + 1);
            last_clock = clock;
            let new = me_rx.borrow_and_update().clone();
            let mut out = Vec::new();
            if let Some(old) = &me
                && new
                    .as_ref()
                    .is_none_or(|n| n.key.public() != old.key.public())
            {
                out.push(encode(old, GONE, clock));
            }
            if let Some(new) = &new {
                out.push(encode(new, HERE, clock));
            }
            me = new;
            let mut broken = Vec::new();
            for (i, l) in &listeners {
                for packet in &out {
                    if let Err(e) = l
                        .socket
                        .send_to(packet, SocketAddrV4::new(GROUP, PORT))
                        .await
                    {
                        tracing::debug!("local network announcement: {e}");
                        broken.push(*i);
                    }
                }
            }
            // Opened again on the next tick.
            for i in broken {
                listeners.remove(&i);
            }
            devices.expire(Instant::now());
        }
        let now = LanState {
            devices: devices.list(me.as_ref().map(|m| m.key.public())),
            private_network: !listeners.is_empty(),
            visible: me.is_some() && !listeners.is_empty(),
        };
        state.send_if_modified(|s| {
            let changed = *s != now;
            *s = now;
            changed
        });
    }
}

#[cfg(not(windows))]
fn private_interfaces() -> Vec<Interface> {
    Vec::new()
}

/// Our IPv4 addresses on connected networks marked as private in Windows.
#[cfg(windows)]
fn private_interfaces() -> Vec<Interface> {
    let adapters = match windows_networks::private_adapters() {
        Ok(a) => a,
        Err(e) => {
            tracing::debug!("network categories: {e}");
            return Vec::new();
        }
    };
    if adapters.is_empty() {
        return Vec::new();
    }
    windows_networks::addresses(&adapters)
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod windows_networks {
    use std::net::Ipv4Addr;

    use windows::Win32::{
        Foundation::{ERROR_BUFFER_OVERFLOW, ERROR_SUCCESS},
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
        System::Com::{
            CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
        },
    };

    use super::Interface;

    /// IDs, as `{GUID}`, of adapters connected to a private network.
    pub fn private_adapters() -> windows::core::Result<Vec<String>> {
        // SAFETY: plain COM use; every interface is released before the
        // matching CoUninitialize.
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
            let found = list_private();
            CoUninitialize();
            found
        }
    }

    unsafe fn list_private() -> windows::core::Result<Vec<String>> {
        let mut found = Vec::new();
        // SAFETY: called with COM initialised on this thread.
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
                let private = connection.IsConnected().is_ok_and(|c| c.as_bool())
                    && connection
                        .GetNetwork()
                        .and_then(|n| n.GetCategory())
                        .is_ok_and(|c| c == NLM_NETWORK_CATEGORY_PRIVATE);
                if private && let Ok(id) = connection.GetAdapterId() {
                    found.push(format!("{{{id:?}}}"));
                }
            }
        }
        Ok(found)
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

    fn me(name: &str) -> Me {
        Me {
            key: SecretKey::generate(),
            name: Some(name.into()),
        }
    }

    #[test]
    fn announcements_are_read_back_and_forged_ones_are_not() {
        let m = me("Ofis");
        let packet = encode(&m, HERE, 7);
        assert_eq!(
            decode(&packet),
            Some((m.key.public(), HERE, 7, Some("Ofis".into())))
        );
        for i in 0..packet.len() {
            let mut bad = packet.clone();
            bad[i] ^= 1;
            assert_eq!(decode(&bad), None, "byte {i}");
            assert_eq!(decode(&packet[..i]), None, "length {i}");
        }
        // Somebody else's ID over our own signature.
        let mut stolen = packet.clone();
        stolen[6..38].copy_from_slice(me("x").key.public().as_bytes());
        assert_eq!(decode(&stolen), None);
    }

    #[test]
    fn the_longest_name_fits_and_hidden_characters_go() {
        let m = me(&"\u{1F600}".repeat(peerdesk_proto::MAX_NAME));
        assert!(decode(&encode(&m, HERE, 1)).is_some());
        let (.., name) = decode(&encode(&me("a\u{202E}b\n"), HERE, 1)).unwrap();
        assert_eq!(name.as_deref(), Some("a b"));
    }

    #[test]
    fn devices_come_go_and_expire() {
        let start = Instant::now();
        let (a, b) = (me("b"), me("A"));
        let mut d = Devices::default();
        let here = encode(&a, HERE, 10);
        d.hear(&here, start);
        d.hear(&encode(&b, HERE, 10), start);
        let names =
            |d: &Devices| -> Vec<_> { d.list(None).into_iter().filter_map(|(_, n)| n).collect() };
        assert_eq!(names(&d), ["A", "b"]);
        assert_eq!(d.list(Some(a.key.public())).len(), 1);

        // An old packet played back neither keeps it alive nor removes it.
        d.hear(&here, start + Duration::from_secs(10));
        d.hear(&encode(&a, GONE, 9), start);
        assert_eq!(names(&d).len(), 2);
        d.hear(&encode(&b, GONE, 11), start);
        assert_eq!(names(&d), ["b"]);
        d.expire(start + EXPIRY);
        assert!(names(&d).is_empty());

        for _ in 0..MAX_DEVICES + 5 {
            d.hear(&encode(&me("x"), HERE, 1), start);
        }
        assert_eq!(d.0.len(), MAX_DEVICES);
    }

    #[test]
    fn only_neighbours_are_on_the_network() {
        let i = Interface {
            addr: Ipv4Addr::new(192, 168, 1, 20),
            prefix: 24,
        };
        assert!(i.contains(Ipv4Addr::new(192, 168, 1, 99)));
        assert!(!i.contains(Ipv4Addr::new(192, 168, 2, 99)));
        assert!(!i.contains(Ipv4Addr::new(8, 8, 8, 8)));
        assert!(Interface { prefix: 0, ..i }.contains(Ipv4Addr::new(8, 8, 8, 8)));
    }

    /// Over the loopback interface, with real sockets.
    #[cfg(windows)]
    #[tokio::test]
    async fn visible_devices_are_found_and_hidden_ones_are_not() {
        async fn until(lan: &Lan, what: impl FnMut(&LanState) -> bool) -> LanState {
            let mut w = lan.watch();
            tokio::time::timeout(Duration::from_secs(15), w.wait_for(what))
                .await
                .expect("in time")
                .unwrap()
                .clone()
        }
        let loopback: Arc<dyn Fn() -> Vec<Interface> + Send + Sync> = Arc::new(|| {
            vec![Interface {
                addr: Ipv4Addr::LOCALHOST,
                prefix: 8,
            }]
        });
        let a = Lan::start_on(loopback.clone());
        let b = Lan::start_on(loopback);
        until(&a, |s| s.private_network).await;
        until(&b, |s| s.private_network).await;

        let key = SecretKey::generate();
        a.show_as(key.clone(), Some("Salon".into()));
        let found = until(&b, |s| !s.devices.is_empty()).await;
        assert_eq!(found.devices, [(key.public(), Some("Salon".into()))]);
        assert!(!found.visible);
        // Neither itself nor the one that only listens.
        let own = until(&a, |s| s.visible).await;
        assert!(own.devices.is_empty());

        a.hide();
        until(&b, |s| s.devices.is_empty()).await;
        until(&a, |s| !s.visible).await;

        // No private network: nothing is sent and nobody is visible.
        let c = Lan::start_on(Arc::new(Vec::new));
        c.show_as(SecretKey::generate(), None);
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(b.watch().borrow().devices.is_empty());
        assert!(!c.watch().borrow().visible);
    }
}
