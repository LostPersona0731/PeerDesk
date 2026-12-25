//! Wake on LAN: switching on a computer that allowed it.
//!
//! The network cards' addresses (MAC) arrive over the encrypted session, are
//! kept encrypted on disk and never shown. The wake-up signal itself has to
//! carry them in the open: that is how a sleeping network card recognises it.

use std::{
    fs,
    net::{SocketAddr, SocketAddrV4},
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Context, Result, bail};
use peerdesk_proto::MAX_WAKE_MACS;
use tokio::net::UdpSocket;

use crate::{dpapi, lan::Interface};

pub type Mac = [u8; 6];

/// Where the signal goes ("discard"; the port hardly matters, the card looks
/// at the contents).
const PORT: u16 = 9;
/// UDP may lose a packet: the signal is sent this many times.
const REPEATS: usize = 3;
/// Longest address of a router kept.
const MAX_ADDRESS: usize = 260;

/// How the errors of [`wake`] begin; the page picks its words by them.
/// Nothing went out: no network here is marked as private in Windows, and
/// no outside address took the signal either.
pub const NO_PRIVATE_NETWORK: &str = "no private network";
/// The signal went to the network we are on, but not to the outside address.
pub const OUTSIDE_UNREACHABLE: &str = "wake-up address not reachable";

/// One computer we may wake.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Target {
    pub macs: Vec<Mac>,
    /// Its router as reached from outside, `host` or `host:port`; may be
    /// empty. Typed in by the user.
    pub address: String,
}

/// The computers we may wake, by PeerDesk ID, in one encrypted file.
pub struct WakeStore {
    path: PathBuf,
    /// ID, cards, outside address.
    entries: Vec<(String, Vec<Mac>, String)>,
}

impl WakeStore {
    pub fn load(path: &Path) -> Self {
        let entries = match fs::read(path) {
            Ok(sealed) => dpapi::unprotect(&sealed)
                .and_then(|raw| Ok(postcard::from_bytes(&raw)?))
                .unwrap_or_else(|e| {
                    tracing::warn!("wake-up list: {e:#}");
                    Vec::new()
                }),
            Err(_) => Vec::new(),
        };
        Self {
            path: path.to_path_buf(),
            entries,
        }
    }

    pub fn get(&self, id: &str) -> Option<Target> {
        self.entries
            .iter()
            .find(|(i, ..)| i == id)
            .map(|(_, macs, address)| Target {
                macs: macs.clone(),
                address: address.clone(),
            })
    }

    pub fn ids(&self) -> Vec<String> {
        self.entries.iter().map(|(id, ..)| id.clone()).collect()
    }

    /// What a computer said about its network cards; none = it no longer
    /// wants to be woken. Returns whether the list changed.
    pub fn set_macs(&mut self, id: &str, macs: &[Mac]) -> Result<bool> {
        let mut macs: Vec<Mac> = macs.iter().copied().filter(is_card).collect();
        macs.truncate(MAX_WAKE_MACS);
        if macs.is_empty() {
            return self.forget(id);
        }
        match self.entries.iter_mut().find(|(i, ..)| i == id) {
            Some((_, old, _)) if *old == macs => return Ok(false),
            Some((_, old, _)) => *old = macs,
            None => self.entries.push((id.to_string(), macs, String::new())),
        }
        self.save()?;
        Ok(true)
    }

    pub fn set_address(&mut self, id: &str, address: &str) -> Result<()> {
        let address = address.trim();
        if !address.is_empty() {
            with_port(address)?;
        }
        let Some(entry) = self.entries.iter_mut().find(|(i, ..)| i == id) else {
            bail!("unknown device");
        };
        if entry.2 != address {
            entry.2 = address.to_string();
            self.save()?;
        }
        Ok(())
    }

    pub fn forget(&mut self, id: &str) -> Result<bool> {
        let before = self.entries.len();
        self.entries.retain(|(i, ..)| i != id);
        let changed = self.entries.len() != before;
        if changed {
            self.save()?;
        }
        Ok(changed)
    }

    fn save(&self) -> Result<()> {
        if let Some(dir) = self.path.parent() {
            fs::create_dir_all(dir)?;
        }
        let sealed = dpapi::protect(&postcard::to_stdvec(&self.entries)?)?;
        let tmp = self.path.with_extension("tmp");
        fs::write(&tmp, sealed).with_context(|| format!("writing {}", tmp.display()))?;
        fs::rename(&tmp, &self.path).with_context(|| format!("saving {}", self.path.display()))
    }
}

/// The address of a single network card, not of a group or nothing at all.
fn is_card(mac: &Mac) -> bool {
    mac[0] & 1 == 0 && *mac != [0; 6]
}

/// `host` or `host:port` with the port filled in.
fn with_port(address: &str) -> Result<String> {
    let (host, port) = match address.rsplit_once(':') {
        // An IPv6 address without a port has colons of its own.
        Some((host, port)) if !host.contains(':') || host.ends_with(']') => {
            (host, port.parse::<u16>().ok().filter(|p| *p != 0))
        }
        _ => (address, Some(PORT)),
    };
    let bare = host
        .strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(host);
    let ok = if bare.contains(':') {
        bare.parse::<std::net::Ipv6Addr>().is_ok()
    } else {
        bare.len() == host.len()
            && !bare.is_empty()
            && bare
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '-' | '.' | '_'))
    };
    match port {
        Some(port) if ok && address.len() <= MAX_ADDRESS => Ok(if bare.contains(':') {
            format!("[{bare}]:{port}")
        } else {
            format!("{bare}:{port}")
        }),
        _ => bail!("invalid wake-up address"),
    }
}

/// The "magic packet": six 0xFF, then the address sixteen times.
fn magic(mac: &Mac) -> Vec<u8> {
    let mut packet = vec![0xff; 6];
    packet.extend(mac.repeat(16));
    packet
}

/// Send the wake-up signal on the networks we are on that Windows has as
/// private, and to the outside address if there is one. On a café's or a
/// hotel's network the addresses of a computer at home are nobody's business,
/// and the computer is not there anyway. Whether anything woke up cannot be
/// known.
pub async fn wake(target: &Target) -> Result<()> {
    let ours = tokio::task::spawn_blocking(crate::lan::private_interfaces)
        .await
        .unwrap_or_default();
    wake_from(target, &ours).await
}

async fn wake_from(target: &Target, ours: &[Interface]) -> Result<()> {
    let packets: Vec<_> = target.macs.iter().map(magic).collect();
    if packets.is_empty() {
        bail!("nothing to wake");
    }
    // (socket, where to, the outside address?)
    let mut routes: Vec<(UdpSocket, SocketAddr, bool)> = Vec::new();
    for network in ours {
        // Bound to our address there, so that it leaves on that network, and
        // sent to that network's own broadcast address, which no router
        // passes on.
        if let Ok(socket) = UdpSocket::bind((network.addr, 0)).await
            && socket.set_broadcast(true).is_ok()
        {
            let all = SocketAddrV4::new(network.broadcast(), PORT);
            routes.push((socket, all.into(), false));
        }
    }
    let private = !routes.is_empty();
    let mut outside_error = None;
    if !target.address.is_empty() {
        match outside_route(&target.address).await {
            Ok((socket, to)) => routes.push((socket, to, true)),
            Err(e) => outside_error = Some(e),
        }
    }
    let (mut here, mut outside) = (false, false);
    for round in 0..REPEATS {
        if round > 0 {
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
        for (socket, to, is_outside) in &routes {
            for packet in &packets {
                match socket.send_to(packet, to).await {
                    Ok(_) if *is_outside => outside = true,
                    Ok(_) => here = true,
                    Err(e) if *is_outside => {
                        outside_error.get_or_insert_with(|| e.into());
                    }
                    Err(e) => tracing::debug!("wake-up signal: {e}"),
                }
            }
        }
    }
    if outside || (here && target.address.is_empty()) {
        return Ok(());
    }
    if here {
        let e = outside_error.unwrap_or_else(|| anyhow::anyhow!("nothing sent"));
        return Err(e.context(OUTSIDE_UNREACHABLE));
    }
    if !private {
        bail!(NO_PRIVATE_NETWORK);
    }
    bail!("the wake-up signal could not be sent");
}

async fn outside_route(address: &str) -> Result<(UdpSocket, SocketAddr)> {
    let found: Vec<_> = tokio::net::lookup_host(with_port(address)?)
        .await?
        .collect();
    let to = *found
        .iter()
        .find(|a| a.is_ipv4())
        .or(found.first())
        .context("no address")?;
    let any = if to.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" };
    let socket = UdpSocket::bind(any).await?;
    socket.set_broadcast(true)?;
    Ok((socket, to))
}

#[cfg(not(windows))]
pub fn own_macs() -> Vec<Mac> {
    Vec::new()
}

/// Addresses of this computer's real network cards in use, cable first.
#[cfg(windows)]
pub fn own_macs() -> Vec<Mac> {
    cards::own_macs()
}

/// Why the wake-up signal will probably not wake this computer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Problem {
    /// No real network card is connected.
    NoCard,
    /// Connected by Wi-Fi only, which hardly any computer wakes by.
    WifiOnly,
    /// The card's driver has waking by the signal switched off.
    CardOff,
    /// This computer sleeps in Modern Standby, for which the card has a
    /// switch of its own: off, or missing, unless somebody turned it on.
    StandbyOff,
}

impl Problem {
    /// How the page knows it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NoCard => "none",
            Self::WifiOnly => "wifi",
            Self::CardOff => "card",
            Self::StandbyOff => "standby",
        }
    }
}

/// What is known of a network card: by Wi-Fi?, its switch for the signal, its
/// switch for the signal in Modern Standby (`None`: the driver has none).
type Card = (bool, Option<bool>, Option<bool>);

/// One cable card that can is enough. `standby`: this computer sleeps in
/// Modern Standby.
#[cfg_attr(not(windows), allow(dead_code))]
fn problem_of(cards: &[Card], standby: bool) -> Option<Problem> {
    if cards.is_empty() {
        return Some(Problem::NoCard);
    }
    let mut found = Some(Problem::WifiOnly);
    for (_, on, on_in_standby) in cards.iter().filter(|(wifi, ..)| !wifi) {
        found = if *on == Some(false) {
            Some(Problem::CardOff)
        } else if standby && *on_in_standby != Some(true) {
            Some(Problem::StandbyOff)
        } else {
            return None;
        };
    }
    found
}

/// Whether something set up on this computer stands in the way of waking it.
/// `None`: nothing found (the BIOS and the router cannot be asked).
#[cfg(not(windows))]
pub fn problem() -> Option<Problem> {
    None
}

/// Whether something set up on this computer stands in the way of waking it.
/// `None`: nothing found (the BIOS and the router cannot be asked).
#[cfg(windows)]
pub fn problem() -> Option<Problem> {
    problem_of(&cards::switches(), cards::modern_standby())
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod cards {
    use windows::Win32::{
        Foundation::ERROR_SUCCESS,
        NetworkManagement::{
            IpHelper::{
                FreeMibTable, GetIfTable2, IF_TYPE_ETHERNET_CSMACD, IF_TYPE_IEEE80211,
                MIB_IF_TABLE2,
            },
            Ndis::IfOperStatusUp,
        },
        System::{
            Power::{GetPwrCapabilities, SYSTEM_POWER_CAPABILITIES},
            Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW},
        },
    };
    use windows::core::{GUID, HSTRING};

    use super::{Card, MAX_WAKE_MACS, Mac, is_card};

    /// `InterfaceAndOperStatusFlags`: a real card; a driver layered on one.
    const HARDWARE: u8 = 1;
    const FILTER: u8 = 2;

    pub fn own_macs() -> Vec<Mac> {
        connected()
            .into_iter()
            .map(|(_, m, _)| m)
            .take(MAX_WAKE_MACS)
            .collect()
    }

    /// What the drivers of the connected cards are set to.
    pub fn switches() -> Vec<Card> {
        connected()
            .into_iter()
            .map(|(wifi, _, id)| {
                let key = driver_key(&id);
                let on = |name| {
                    let value = text(key.as_deref()?, name)?;
                    Some(value.trim() != "0")
                };
                (
                    wifi,
                    on("*WakeOnMagicPacket"),
                    on("*ModernStandbyWoLMagicPacket"),
                )
            })
            .collect()
    }

    /// "S0 low power idle" in place of the older kinds of sleep.
    pub fn modern_standby() -> bool {
        let mut can = SYSTEM_POWER_CAPABILITIES::default();
        // SAFETY: plain data, filled in by the call.
        unsafe { GetPwrCapabilities(&mut can) && can.AoAc }
    }

    /// Where Windows keeps the settings of network drivers, one numbered key each.
    const DRIVERS: &str =
        r"SYSTEM\CurrentControlSet\Control\Class\{4d36e972-e325-11ce-bfc1-08002be10318}";
    const MAX_DRIVERS: u32 = 500;

    fn driver_key(card: &GUID) -> Option<String> {
        let id = format!("{{{card:?}}}");
        (0..MAX_DRIVERS)
            .map(|n| format!(r"{DRIVERS}\{n:04}"))
            .find(|key| text(key, "NetCfgInstanceId").is_some_and(|i| i.eq_ignore_ascii_case(&id)))
    }

    /// A text value of the registry; needs no administrator.
    fn text(key: &str, name: &str) -> Option<String> {
        let mut buf = [0u16; 128];
        let mut len = size_of_val(&buf) as u32;
        // SAFETY: the strings outlive the call, which writes at most `len` bytes.
        let read = unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                &HSTRING::from(key),
                &HSTRING::from(name),
                RRF_RT_REG_SZ,
                None,
                Some(buf.as_mut_ptr().cast()),
                Some(&mut len),
            )
        };
        (read == ERROR_SUCCESS).then(|| {
            let end = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
            String::from_utf16_lossy(&buf[..end])
        })
    }

    /// The real cards in use, cable first: by Wi-Fi?, address, Windows' id.
    fn connected() -> Vec<(bool, Mac, GUID)> {
        let mut found: Vec<(bool, Mac, GUID)> = Vec::new();
        // SAFETY: the table holds `NumEntries` rows and is freed once, after
        // the last use.
        unsafe {
            let mut table: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
            if GetIfTable2(&mut table) != ERROR_SUCCESS || table.is_null() {
                return Vec::new();
            }
            let rows = std::slice::from_raw_parts(
                (&raw const (*table).Table)
                    .cast::<windows::Win32::NetworkManagement::IpHelper::MIB_IF_ROW2>(),
                (*table).NumEntries as usize,
            );
            for r in rows {
                let flags = r.InterfaceAndOperStatusFlags._bitfield;
                let real = flags & HARDWARE != 0 && flags & FILTER == 0;
                let wifi = r.Type == IF_TYPE_IEEE80211;
                if !real
                    || !(wifi || r.Type == IF_TYPE_ETHERNET_CSMACD)
                    || r.OperStatus != IfOperStatusUp
                    || r.PhysicalAddressLength != 6
                {
                    continue;
                }
                let Some(mac) = r.PhysicalAddress.first_chunk::<6>().copied() else {
                    continue;
                };
                if is_card(&mac) && !found.iter().any(|(_, m, _)| *m == mac) {
                    found.push((wifi, mac, r.InterfaceGuid));
                }
            }
            FreeMibTable(table.cast());
        }
        found.sort_by_key(|(wifi, mac, _)| (*wifi, *mac));
        found
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: Mac = [2, 0, 0, 0, 0, 1];

    #[test]
    fn the_signal_has_the_known_form() {
        let p = magic(&A);
        assert_eq!(p.len(), 102);
        assert_eq!(p[..6], [0xff; 6]);
        assert!(p[6..].chunks(6).all(|c| c == A));
    }

    #[test]
    fn what_keeps_this_computer_asleep_is_found() {
        const CABLE: Card = (false, Some(true), None);
        assert_eq!(problem_of(&[], false), Some(Problem::NoCard));
        assert_eq!(
            problem_of(&[(true, Some(true), Some(true))], false),
            Some(Problem::WifiOnly)
        );
        // In the older kind of sleep the ordinary switch is all there is.
        assert_eq!(problem_of(&[CABLE], false), None);
        assert_eq!(problem_of(&[(false, None, None)], false), None);
        assert_eq!(
            problem_of(&[(false, Some(false), None)], false),
            Some(Problem::CardOff)
        );
        // Modern Standby has a switch of its own, off unless turned on.
        assert_eq!(problem_of(&[CABLE], true), Some(Problem::StandbyOff));
        assert_eq!(
            problem_of(&[(false, Some(true), Some(false))], true),
            Some(Problem::StandbyOff)
        );
        let ready = (false, Some(true), Some(true));
        assert_eq!(problem_of(&[ready], true), None);
        // One that can is enough.
        assert_eq!(problem_of(&[CABLE, ready, (true, None, None)], true), None);
        // Asking Windows works, whatever this computer has.
        println!("here: {:?}", problem());
    }

    #[test]
    fn addresses_get_a_port_and_nonsense_is_refused() {
        for (given, full) in [
            ("ev.example.com", "ev.example.com:9"),
            ("ev.example.com:4000", "ev.example.com:4000"),
            ("203.0.113.5", "203.0.113.5:9"),
            ("203.0.113.5:7", "203.0.113.5:7"),
            ("2001:db8::1", "[2001:db8::1]:9"),
            ("[2001:db8::1]:40", "[2001:db8::1]:40"),
        ] {
            assert_eq!(with_port(given).unwrap(), full);
        }
        for bad in [
            "", ":9", "a b", "http://a", "a:0", "a:99999", "a:x", "a/b", "[a]:9", "x:1:2",
        ] {
            assert!(with_port(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_list_is_kept_encrypted_and_can_be_taken_back() {
        let dir = std::env::temp_dir().join(format!("peerdesk-wake-{}", std::process::id()));
        let path = dir.join("wake.dat");
        let mut s = WakeStore::load(&path);
        assert!(s.set_address("x", "a.example").is_err());
        // Group and empty addresses are not cards.
        assert!(!s.set_macs("x", &[[0; 6], [1, 0, 0, 0, 0, 0]]).unwrap());
        assert!(s.set_macs("x", &[A, [0; 6]]).unwrap());
        assert!(!s.set_macs("x", &[A]).unwrap());
        s.set_address("x", " a.example:9 ").unwrap();
        assert!(s.set_address("x", "a b").is_err());

        let again = WakeStore::load(&path);
        let t = again.get("x").unwrap();
        assert_eq!((t.macs, t.address.as_str()), (vec![A], "a.example:9"));
        #[cfg(windows)]
        assert!(!fs::read(&path).unwrap().windows(6).any(|w| w == A));

        // A new card keeps the address; no card forgets the computer.
        assert!(s.set_macs("x", &[[2, 0, 0, 0, 0, 2]]).unwrap());
        assert_eq!(s.get("x").unwrap().address, "a.example:9");
        assert!(s.set_macs("x", &[]).unwrap());
        assert!(WakeStore::load(&path).ids().is_empty());
        let _ = fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn the_signal_reaches_the_outside_address() {
        let router = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let (socket, to) = outside_route(&router.local_addr().unwrap().to_string())
            .await
            .unwrap();
        socket.send_to(&magic(&A), to).await.unwrap();
        let mut buf = [0; 200];
        let n = router.recv(&mut buf).await.unwrap();
        assert_eq!(buf[..n], magic(&A));
        assert!(wake(&Target::default()).await.is_err());
    }

    #[tokio::test]
    async fn the_outside_address_takes_the_signal_from_any_network() {
        // On no private network at all: with an outside address the signal
        // still goes out.
        let router = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let target = Target {
            macs: vec![A],
            address: router.local_addr().unwrap().to_string(),
        };
        wake_from(&target, &[]).await.unwrap();
        let mut buf = [0; 200];
        let n = router.recv(&mut buf).await.unwrap();
        assert_eq!(buf[..n], magic(&A));
    }

    /// The computer hears its own broadcast, so this shows that it goes out.
    #[tokio::test]
    #[ignore = "sends a signal for a made-up card on the real private network"]
    async fn the_signal_goes_out_on_the_private_network() {
        let heard = UdpSocket::bind(("0.0.0.0", PORT)).await.unwrap();
        let target = Target {
            macs: vec![A],
            address: String::new(),
        };
        wake(&target).await.unwrap();
        let mut buf = [0; 200];
        let n = tokio::time::timeout(Duration::from_secs(2), heard.recv(&mut buf))
            .await
            .expect("nothing was heard")
            .unwrap();
        assert_eq!(buf[..n], magic(&A));
    }

    #[tokio::test]
    async fn what_went_wrong_is_told_apart() {
        let said = |r: Result<()>| format!("{:#}", r.unwrap_err());
        let mut target = Target {
            macs: vec![A],
            address: String::new(),
        };
        // No private network and nowhere else to send to.
        let e = said(wake_from(&target, &[]).await);
        assert!(e.starts_with(NO_PRIVATE_NETWORK), "{e}");
        // An outside address that is no address does not change that.
        target.address = "a b".into();
        let e = said(wake_from(&target, &[]).await);
        assert!(e.starts_with(NO_PRIVATE_NETWORK), "{e}");
        // Sent on the network here (this computer itself), not outside.
        let e = said(wake_from(&target, &[Interface::LOOPBACK]).await);
        assert!(e.starts_with(OUTSIDE_UNREACHABLE), "{e}");
        target.address.clear();
        wake_from(&target, &[Interface::LOOPBACK]).await.unwrap();
    }
}
