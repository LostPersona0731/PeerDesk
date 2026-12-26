//! User settings, stored as JSON next to the identity key.

use std::path::PathBuf;

use peerdesk_proto::Permissions;
use serde::{Deserialize, Serialize};

/// A device we connected to or that connected to us.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Device {
    pub id: String,
    /// Name the user gave it here; empty = use `remote_name`.
    #[serde(default)]
    pub name: String,
    /// Name the device introduced itself with on the last connection.
    #[serde(default)]
    pub remote_name: String,
    /// Last connection, seconds since the Unix epoch.
    #[serde(default)]
    pub last_seen: u64,
    /// Pinned devices always stay in the list.
    #[serde(default)]
    pub pinned: bool,
    /// Unattended access: may connect without anyone here approving, with
    /// at most these permissions. Only while `Settings::unattended` is on.
    #[serde(default)]
    pub unattended: Option<Permissions>,
    /// Full access when it connects, asked or not. Only while
    /// `Settings::full_access` is on.
    #[serde(default)]
    pub full_access: bool,
}

/// Old address book entry (settings written before devices existed).
#[derive(Debug, Clone, Deserialize)]
struct Contact {
    id: String,
    name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Own iroh-relay server; empty = n0's free public relays.
    pub relay_url: String,
    /// Always relay: the peer never sees our IP, even after approval.
    pub private_mode: bool,
    /// UDP port for direct connections; 0 = a free one at random on every
    /// start. A fixed one can be forwarded on a router.
    pub port: u16,
    /// Find devices on the local network and be found there (see
    /// `peerdesk_net::lan`). Never announced in private mode or incognito.
    pub lan_discovery: bool,
    /// Only devices from `devices` may send connection requests; everyone
    /// else is turned away without asking.
    pub restricted: bool,
    /// Master switch for unattended access (see `Device::unattended`).
    pub unattended: bool,
    /// Master switch for full access (see `Device::full_access`): with
    /// control, also PeerDesk's own windows, and administrators' windows such
    /// as Task Manager (see `admin`). `set_full_access` changes it.
    pub full_access: bool,
    /// Closing the window keeps PeerDesk running in the notification area.
    pub close_to_tray: bool,
    /// Introduce ourselves with the Windows computer name.
    pub use_system_name: bool,
    /// Our own name when `use_system_name` is off.
    pub device_name: String,
    /// The user went through the name screen once.
    pub name_set: bool,
    /// Last version whose "what's new" the user saw.
    pub seen_version: String,
    /// Download new versions in the background and install them while
    /// PeerDesk is not in use (see `autoupdate`). Off: the start-up check
    /// asks first.
    pub auto_update: bool,
    /// When viewing: ask the host to encode on its GPU.
    pub prefer_gpu: bool,
    /// When viewing: stream the host's sound.
    pub audio: bool,
    /// When controlling: where the Windows key and the other system shortcuts
    /// act. "remote": on the other side (always, as in 0.6.2), "local": on
    /// this computer, "fullscreen": on the other side while the viewer is
    /// full screen. Settings from before it are "remote".
    pub system_keys: String,
    /// While this screen is shared: no desktop picture (see `wallpaper`).
    /// Off unless switched on.
    pub hide_wallpaper: bool,
    /// The one monitor others may see (`MonitorInfo::id` in peerdesk-capture),
    /// connected or not; empty = all of them.
    pub share_monitor: String,
    /// Devices with unattended access learn how to switch this computer on
    /// (Wake on LAN). Off unless switched on.
    pub allow_wake: bool,
    /// While this screen is shared: the viewer's window is black in other
    /// programs' screenshots, recordings and screen sharing.
    pub protect_view: bool,
    /// Upper limit for file uploads in Mbit/s; 0 = unlimited.
    pub upload_limit_mbps: u32,
    /// Where received files go; empty = Downloads\PeerDesk.
    pub downloads_dir: String,
    /// Where screenshots and recordings go; empty = Videos\PeerDesk.
    pub recordings_dir: String,
    /// Write the troubleshooting log (see `logfile`). Off unless switched on.
    pub log_to_file: bool,
    /// UI language: a code like "tr", or "auto": the one Windows is in, if
    /// PeerDesk speaks it, English otherwise (see `i18n`). Settings from before it are "auto".
    pub language: String,
    /// Which change of defaults this file has been through (see
    /// `DEFAULTS_REV`). Files from before it read as 0.
    #[serde(default)]
    pub(crate) defaults_rev: u32,
    pub devices: Vec<Device>,
    #[serde(skip_serializing)]
    contacts: Vec<Contact>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            relay_url: String::new(),
            private_mode: false,
            port: 0,
            lan_discovery: true,
            restricted: false,
            unattended: false,
            full_access: false,
            close_to_tray: true,
            use_system_name: true,
            device_name: String::new(),
            name_set: false,
            seen_version: String::new(),
            auto_update: true,
            prefer_gpu: true,
            audio: true,
            system_keys: "remote".into(),
            hide_wallpaper: false,
            share_monitor: String::new(),
            allow_wake: false,
            protect_view: true,
            upload_limit_mbps: 0,
            downloads_dir: String::new(),
            recordings_dir: String::new(),
            log_to_file: false,
            language: "auto".into(),
            defaults_rev: DEFAULTS_REV,
            devices: Vec::new(),
            contacts: Vec::new(),
        }
    }
}

/// Bumped when a default changes for everyone, saved or not.
/// 1 (0.8.1): the wallpaper stays (0.7.0 hid it unasked and the file
/// kept that), and Windows shortcuts always go to the other side.
const DEFAULTS_REV: u32 = 1;

/// Unpinned devices kept in history; the UI shows fewer.
const HISTORY: usize = 30;

/// The lowest port that may be chosen: the ones below are other services'.
pub const MIN_PORT: u16 = 1024;

fn path() -> PathBuf {
    peerdesk_net::identity::default_config_dir().join("settings.json")
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// The computer name Windows shows (e.g. `DESKTOP-4K2J9`).
pub fn system_name() -> String {
    std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_default()
}

impl Settings {
    /// The settings, and whether this is the first start (no settings yet).
    pub fn load() -> (Self, bool) {
        let file = std::fs::read(path()).ok();
        let first_run = file.is_none();
        let mut s: Self = file
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        // Address book entries become pinned devices.
        for c in std::mem::take(&mut s.contacts) {
            if !s.devices.iter().any(|d| d.id == c.id) {
                s.devices.push(Device {
                    id: c.id,
                    name: c.name,
                    pinned: true,
                    ..Device::default()
                });
            }
        }
        if s.defaults_rev < 1 {
            s.hide_wallpaper = false;
            s.system_keys = "remote".into();
        }
        if s.defaults_rev < DEFAULTS_REV {
            s.defaults_rev = DEFAULTS_REV;
            if !first_run {
                let _ = s.save().inspect_err(|e| tracing::warn!("settings: {e}"));
            }
        }
        (s, first_run)
    }

    /// Refuse values the settings page never sends.
    pub fn validate(&self) -> anyhow::Result<()> {
        if self.port != 0 && self.port < MIN_PORT {
            anyhow::bail!("the port must be between {MIN_PORT} and 65535");
        }
        Ok(())
    }

    pub fn save(&self) -> anyhow::Result<()> {
        let p = path();
        if let Some(dir) = p.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = p.with_extension("tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(self)?)?;
        std::fs::rename(tmp, p)?;
        Ok(())
    }

    /// The only monitor others may see, if it is limited to one.
    pub fn only_monitor(&self) -> Option<String> {
        (!self.share_monitor.is_empty()).then(|| self.share_monitor.clone())
    }

    pub fn downloads(&self) -> PathBuf {
        if self.downloads_dir.trim().is_empty() {
            peerdesk_net::identity::default_downloads_dir()
        } else {
            PathBuf::from(self.downloads_dir.trim())
        }
    }

    pub fn recordings(&self) -> PathBuf {
        if self.recordings_dir.trim().is_empty() {
            peerdesk_net::identity::default_recordings_dir()
        } else {
            PathBuf::from(self.recordings_dir.trim())
        }
    }

    /// The name we introduce ourselves with (incognito mode makes one up
    /// instead, see `Core`).
    pub fn my_name(&self) -> Option<String> {
        let name = if self.use_system_name {
            system_name()
        } else {
            self.device_name.clone()
        };
        peerdesk_proto::clean_name(&name)
    }

    /// Record a connection with `id` now, and the name it gave (if any).
    pub fn touch_device(&mut self, id: &str, remote_name: Option<&str>) {
        let idx = match self.devices.iter().position(|d| d.id == id) {
            Some(i) => i,
            None => {
                self.devices.push(Device {
                    id: id.to_string(),
                    ..Device::default()
                });
                self.devices.len() - 1
            }
        };
        let d = &mut self.devices[idx];
        d.last_seen = now();
        if let Some(n) = remote_name {
            d.remote_name = n.to_string();
        }
        self.prune();
    }

    /// Add or change a device. `None` fields stay as they are.
    pub fn update_device(&mut self, id: &str, name: Option<String>, pinned: Option<bool>) {
        let idx = match self.devices.iter().position(|d| d.id == id) {
            Some(i) => i,
            None => {
                self.devices.push(Device {
                    id: id.to_string(),
                    ..Device::default()
                });
                self.devices.len() - 1
            }
        };
        let d = &mut self.devices[idx];
        if let Some(n) = name {
            d.name = n.trim().to_string();
        }
        if let Some(p) = pinned {
            d.pinned = p;
        }
        self.prune();
    }

    /// Give a listed device unattended access (`Some`), or take it away.
    /// Such a device is pinned, so it never drops out of the history.
    pub fn set_unattended(&mut self, id: &str, allowed: Option<Permissions>) -> anyhow::Result<()> {
        let d = self
            .devices
            .iter_mut()
            .find(|d| d.id == id)
            .ok_or_else(|| anyhow::anyhow!("unknown device"))?;
        d.unattended = allowed.map(|p| Permissions { view: true, ..p });
        if d.unattended.is_some() {
            d.pinned = true;
        }
        Ok(())
    }

    /// What `peer` may do without approval, if unattended access is on and
    /// this device has it.
    pub fn unattended_for(&self, peer: &str) -> Option<Permissions> {
        if !self.unattended {
            return None;
        }
        self.devices.iter().find(|d| d.id == peer)?.unattended
    }

    /// May `peer` switch this computer on when it is off?
    pub fn wakeable_by(&self, peer: &str) -> bool {
        self.allow_wake && self.unattended_for(peer).is_some()
    }

    /// May any device switch this computer on?
    pub fn wakeable(&self) -> bool {
        self.devices.iter().any(|d| self.wakeable_by(&d.id))
    }

    /// Give a listed device full access, or take it away. Such a device is
    /// pinned, so it never drops out of the history.
    pub fn set_device_full_access(&mut self, id: &str, on: bool) -> anyhow::Result<()> {
        let d = self
            .devices
            .iter_mut()
            .find(|d| d.id == id)
            .ok_or_else(|| anyhow::anyhow!("unknown device"))?;
        d.full_access = on;
        if on {
            d.pinned = true;
        }
        Ok(())
    }

    /// Whether `peer` gets full access when it connects. Takes the switch in
    /// the settings and the one of this very device; unattended access has
    /// nothing to do with it.
    pub fn full_access_for(&self, peer: &str) -> bool {
        self.full_access && self.devices.iter().any(|d| d.id == peer && d.full_access)
    }

    /// What the UI calls a device: our name for it, its own, or a short ID.
    pub fn display_name(&self, id: &str) -> String {
        let d = self.devices.iter().find(|d| d.id == id);
        d.map(|d| {
            if d.name.is_empty() {
                &d.remote_name
            } else {
                &d.name
            }
        })
        .filter(|n| !n.is_empty())
        .cloned()
        .unwrap_or_else(|| format!("{}…", id.chars().take(6).collect::<String>()))
    }

    pub fn remove_device(&mut self, id: &str) {
        self.devices.retain(|d| d.id != id);
    }

    fn prune(&mut self) {
        self.devices.sort_by_key(|d| std::cmp::Reverse(d.last_seen));
        let mut unpinned = 0;
        self.devices.retain(|d| {
            if d.pinned {
                return true;
            }
            unpinned += 1;
            unpinned <= HISTORY
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_keeps_pinned_and_recent() {
        let mut s = Settings::default();
        s.update_device("pinned", Some("Ev".into()), Some(true));
        for i in 0..40 {
            s.touch_device(&format!("d{i}"), None);
        }
        assert!(s.devices.iter().any(|d| d.id == "pinned" && d.pinned));
        assert_eq!(s.devices.iter().filter(|d| !d.pinned).count(), HISTORY);
        s.touch_device("pinned", Some("OFIS-PC"));
        let d = s.devices.iter().find(|d| d.id == "pinned").unwrap();
        assert_eq!((d.name.as_str(), d.remote_name.as_str()), ("Ev", "OFIS-PC"));
        // A device that stops telling its name keeps the last one we saw.
        s.touch_device("pinned", None);
        let d = s.devices.iter().find(|d| d.id == "pinned").unwrap();
        assert_eq!(d.remote_name, "OFIS-PC");
    }

    #[test]
    fn old_contacts_become_pinned() {
        let s: Settings =
            serde_json::from_str(r#"{"contacts":[{"id":"abc","name":"Annem"}]}"#).unwrap();
        let mut s = s;
        for c in std::mem::take(&mut s.contacts) {
            s.update_device(&c.id, Some(c.name), Some(true));
        }
        assert_eq!(s.devices[0].name, "Annem");
        assert!(s.devices[0].pinned);
    }

    #[test]
    fn only_devices_let_in_unasked_may_wake() {
        let mut s = Settings::default();
        s.touch_device("friend", None);
        s.set_unattended("friend", Some(Permissions::default()))
            .unwrap();
        s.unattended = true;
        assert!(!s.wakeable_by("friend") && !s.wakeable());
        s.allow_wake = true;
        assert!(s.wakeable_by("friend") && s.wakeable());
        assert!(!s.wakeable_by("other"));
        s.unattended = false;
        assert!(!s.wakeable_by("friend") && !s.wakeable());
    }

    #[test]
    fn full_access_needs_the_switch_and_the_device() {
        let mut s = Settings::default();
        s.touch_device("friend", None);
        s.touch_device("guest", None);
        assert!(s.set_device_full_access("stranger", true).is_err());
        // The switch alone gives it to nobody, unattended or not.
        s.full_access = true;
        s.unattended = true;
        s.set_unattended("guest", Some(Permissions::FULL)).unwrap();
        assert!(!s.full_access_for("friend") && !s.full_access_for("guest"));
        // The device needs no unattended access.
        s.set_device_full_access("friend", true).unwrap();
        s.unattended = false;
        assert!(s.full_access_for("friend") && s.unattended_for("friend").is_none());
        assert!(!s.full_access_for("guest") && !s.full_access_for("stranger"));
        assert!(s.devices.iter().any(|d| d.id == "friend" && d.pinned));
        // Its own switch alone does not give it either.
        s.full_access = false;
        assert!(!s.full_access_for("friend"));
        s.full_access = true;
        s.set_device_full_access("friend", false).unwrap();
        assert!(!s.full_access_for("friend"));
    }

    #[test]
    fn unattended_needs_master_switch_and_device() {
        let mut s = Settings::default();
        s.touch_device("friend", None);
        let p = Permissions {
            control: true,
            ..Permissions::default()
        };
        assert!(s.set_unattended("stranger", Some(p)).is_err());
        s.set_unattended("friend", Some(p)).unwrap();
        let d = s.devices.iter().find(|d| d.id == "friend").unwrap();
        assert!(d.pinned && d.unattended.unwrap().view);
        // Off by default: the device list alone lets nobody in.
        assert_eq!(s.unattended_for("friend"), None);
        s.unattended = true;
        assert_eq!(s.unattended_for("friend").map(|p| p.control), Some(true));
        assert_eq!(s.unattended_for("stranger"), None);
        s.set_unattended("friend", None).unwrap();
        assert_eq!(s.unattended_for("friend"), None);
        // Renaming or pinning keeps the access.
        s.set_unattended("friend", Some(p)).unwrap();
        s.update_device("friend", Some("Ev".into()), Some(false));
        assert!(s.unattended_for("friend").is_some());
        s.remove_device("friend");
        assert_eq!(s.unattended_for("friend"), None);
    }

    #[test]
    fn names() {
        let mut s = Settings {
            use_system_name: false,
            device_name: "  Salon\tPC ".into(),
            ..Default::default()
        };
        assert_eq!(s.my_name().as_deref(), Some("Salon PC"));
        s.device_name = "   ".into();
        assert_eq!(s.my_name(), None);
        // Settings from 0.3 (no name fields yet) ask for a name once.
        let old: Settings = serde_json::from_str(r#"{"require_password":true}"#).unwrap();
        assert!(old.use_system_name && !old.name_set);
    }

    #[test]
    fn language_follows_the_system_unless_chosen() {
        let lang = |json: &str| serde_json::from_str::<Settings>(json).unwrap().language;
        // From before the setting, or a fresh install.
        // (Incognito is no longer saved; old files with it still load.)
        assert_eq!(lang(r#"{"incognito":true}"#), "auto");
        assert_eq!(Settings::default().language, "auto");
        assert_eq!(lang(r#"{"language":"en"}"#), "en");
    }

    #[test]
    fn port_is_random_unless_chosen() {
        let port = |json: &str| serde_json::from_str::<Settings>(json).unwrap().port;
        // From before the setting, or a fresh install.
        assert_eq!(port(r#"{"incognito":true}"#), 0);
        assert_eq!(Settings::default().port, 0);
        assert_eq!(port(r#"{"port":41641}"#), 41641);
        let with = |port| Settings {
            port,
            ..Default::default()
        };
        assert!(with(0).validate().is_ok());
        assert!(with(MIN_PORT).validate().is_ok());
        assert!(with(65535).validate().is_ok());
        assert!(with(80).validate().is_err());
    }

    #[test]
    fn updates_itself_unless_turned_off() {
        let auto = |json: &str| serde_json::from_str::<Settings>(json).unwrap().auto_update;
        // From before the setting, or a fresh install.
        assert!(auto(r#"{"incognito":true}"#));
        assert!(Settings::default().auto_update);
        assert!(!auto(r#"{"auto_update":false}"#));
    }

    #[test]
    fn the_log_is_off_unless_switched_on() {
        let log = |json: &str| serde_json::from_str::<Settings>(json).unwrap().log_to_file;
        // A fresh install, and settings from before the switch.
        assert!(!Settings::default().log_to_file);
        assert!(!log(r#"{"language":"tr"}"#));
        assert!(log(r#"{"log_to_file":true}"#));
    }

    #[test]
    fn system_keys_go_over_unless_chosen() {
        let keys = |json: &str| serde_json::from_str::<Settings>(json).unwrap().system_keys;
        // From before the setting (0.6.2 always sent them), or a fresh install.
        assert_eq!(keys(r#"{"audio":true}"#), "remote");
        assert_eq!(Settings::default().system_keys, "remote");
        assert_eq!(keys(r#"{"system_keys":"local"}"#), "local");
    }

    #[test]
    fn wallpaper_stays_unless_turned_on() {
        let hide = |json: &str| {
            serde_json::from_str::<Settings>(json)
                .unwrap()
                .hide_wallpaper
        };
        // From before the setting, or a fresh install.
        assert!(!hide(r#"{"audio":true}"#));
        assert!(!Settings::default().hide_wallpaper);
        // Files from before it are protected too.
        assert!(serde_json::from_str::<Settings>("{}").unwrap().protect_view);
        assert!(hide(r#"{"hide_wallpaper":true}"#));
    }

    #[test]
    fn every_monitor_is_shared_unless_one_is_chosen() {
        let only = |json: &str| {
            serde_json::from_str::<Settings>(json)
                .unwrap()
                .only_monitor()
        };
        // From before the setting, or a fresh install.
        assert_eq!(only(r#"{"audio":true}"#), None);
        assert_eq!(Settings::default().only_monitor(), None);
        assert_eq!(only(r#"{"share_monitor":"X"}"#), Some("X".into()));
    }

    #[test]
    fn old_files_are_marked_for_the_new_defaults() {
        let rev = |json: &str| serde_json::from_str::<Settings>(json).unwrap().defaults_rev;
        assert_eq!(rev(r#"{"hide_wallpaper":true}"#), 0);
        assert_eq!(rev(r#"{"defaults_rev":1}"#), 1);
        assert_eq!(Settings::default().defaults_rev, DEFAULTS_REV);
    }
}
