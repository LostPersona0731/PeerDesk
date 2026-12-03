//! User settings, stored as JSON next to the identity key.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// A device we connected to or that connected to us.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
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
    /// Only devices from `devices` may send connection requests; everyone
    /// else is turned away without asking.
    pub restricted: bool,
    /// Introduce ourselves with the Windows computer name.
    pub use_system_name: bool,
    /// Our own name when `use_system_name` is off.
    pub device_name: String,
    /// The user went through the name screen once.
    pub name_set: bool,
    /// Incognito: tell nobody our device name.
    pub incognito: bool,
    /// Last version whose "what's new" the user saw.
    pub seen_version: String,
    /// When viewing: ask the host to encode on its GPU.
    pub prefer_gpu: bool,
    /// When viewing: stream the host's sound.
    pub audio: bool,
    /// Upper limit for file uploads in Mbit/s; 0 = unlimited.
    pub upload_limit_mbps: u32,
    /// Where received files go; empty = Downloads\PeerDesk.
    pub downloads_dir: String,
    pub devices: Vec<Device>,
    #[serde(skip_serializing)]
    contacts: Vec<Contact>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            relay_url: String::new(),
            private_mode: false,
            restricted: false,
            use_system_name: true,
            device_name: String::new(),
            name_set: false,
            incognito: false,
            seen_version: String::new(),
            prefer_gpu: true,
            audio: true,
            upload_limit_mbps: 0,
            downloads_dir: String::new(),
            devices: Vec::new(),
            contacts: Vec::new(),
        }
    }
}

/// Unpinned devices kept in history; the UI shows fewer.
const HISTORY: usize = 30;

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
                    remote_name: String::new(),
                    last_seen: 0,
                    pinned: true,
                });
            }
        }
        (s, first_run)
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

    pub fn downloads(&self) -> PathBuf {
        if self.downloads_dir.trim().is_empty() {
            peerdesk_net::identity::default_downloads_dir()
        } else {
            PathBuf::from(self.downloads_dir.trim())
        }
    }

    /// The name we introduce ourselves with; `None` in incognito mode.
    pub fn my_name(&self) -> Option<String> {
        if self.incognito {
            return None;
        }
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
                    name: String::new(),
                    remote_name: String::new(),
                    last_seen: 0,
                    pinned: false,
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
                    name: String::new(),
                    remote_name: String::new(),
                    last_seen: 0,
                    pinned: false,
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
    fn names() {
        let mut s = Settings {
            use_system_name: false,
            device_name: "  Salon\tPC ".into(),
            ..Default::default()
        };
        assert_eq!(s.my_name().as_deref(), Some("Salon PC"));
        s.incognito = true;
        assert_eq!(s.my_name(), None);
        s.incognito = false;
        s.device_name = "   ".into();
        assert_eq!(s.my_name(), None);
        // Settings from 0.3 (no name fields yet) ask for a name once.
        let old: Settings = serde_json::from_str(r#"{"require_password":true}"#).unwrap();
        assert!(old.use_system_name && !old.name_set);
    }
}
