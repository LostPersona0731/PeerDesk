//! Persistent node identity.
//!
//! File format: `PDK1` magic followed by the 32-byte secret key sealed with
//! DPAPI (bound to the Windows user). Older plaintext files (32 raw bytes) are
//! migrated on first load.

use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use iroh::SecretKey;

use crate::dpapi;

const MAGIC: &[u8; 4] = b"PDK1";

/// Settings directory: `%APPDATA%\PeerDesk` (or `~/.config/peerdesk` elsewhere).
pub fn default_config_dir() -> PathBuf {
    std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .map(|p| p.join("PeerDesk"))
        .or_else(|| {
            std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config").join("peerdesk"))
        })
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Default location: `%APPDATA%\PeerDesk\identity.key`.
pub fn default_key_path() -> PathBuf {
    default_config_dir().join("identity.key")
}

/// Default data directory: `%LOCALAPPDATA%\PeerDesk` (or `~/.local/share/peerdesk`).
pub fn default_data_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(|p| PathBuf::from(p).join("PeerDesk"))
        .or_else(|| {
            std::env::var_os("HOME").map(|h| {
                PathBuf::from(h)
                    .join(".local")
                    .join("share")
                    .join("peerdesk")
            })
        })
        .unwrap_or_else(|| PathBuf::from("peerdesk-data"))
}

/// Default folder for received files: `~/Downloads/PeerDesk`.
pub fn default_downloads_dir() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(|h| PathBuf::from(h).join("Downloads").join("PeerDesk"))
        .unwrap_or_else(|| PathBuf::from("PeerDesk-Downloads"))
}

/// Default folder for screenshots and recordings: `~/Videos/PeerDesk`.
pub fn default_recordings_dir() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(|h| PathBuf::from(h).join("Videos").join("PeerDesk"))
        .unwrap_or_else(|| PathBuf::from("PeerDesk-Recordings"))
}

/// Load the key at `path`, creating a new one if it does not exist.
pub fn load_or_create(path: &Path) -> Result<SecretKey> {
    match fs::read(path) {
        Ok(bytes) => {
            if let Some(sealed) = bytes.strip_prefix(MAGIC) {
                let raw = dpapi::unprotect(sealed)
                    .with_context(|| format!("decrypting {}", path.display()))?;
                let Ok(raw) = <[u8; 32]>::try_from(raw.as_slice()) else {
                    bail!("corrupt identity file {}", path.display());
                };
                return Ok(SecretKey::from_bytes(&raw));
            }
            let Ok(raw) = <[u8; 32]>::try_from(bytes.as_slice()) else {
                bail!("corrupt identity file {}", path.display());
            };
            // Plaintext key from an older version: seal it now.
            let key = SecretKey::from_bytes(&raw);
            save(path, &key)?;
            tracing::info!("identity key migrated to DPAPI encryption");
            Ok(key)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let key = SecretKey::generate();
            save(path, &key)?;
            Ok(key)
        }
        Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
    }
}

/// Replace the identity with a fresh one (old ID stops working).
pub fn regenerate(path: &Path) -> Result<SecretKey> {
    let key = SecretKey::generate();
    save(path, &key)?;
    Ok(key)
}

fn save(path: &Path, key: &SecretKey) -> Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    // Write to a temp file first so a crash never leaves a half-written key.
    let tmp = path.with_extension("tmp");
    let mut f = fs::File::create(&tmp).with_context(|| format!("creating {}", tmp.display()))?;
    f.write_all(MAGIC)?;
    f.write_all(&dpapi::protect(&key.to_bytes())?)?;
    f.sync_all()?;
    drop(f);
    fs::rename(&tmp, path).with_context(|| format!("saving {}", path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn create_then_reload_keeps_id() {
        let dir = std::env::temp_dir().join(format!("peerdesk-test-{}", std::process::id()));
        let path = dir.join("identity.key");
        let _ = fs::remove_dir_all(&dir);

        let a = load_or_create(&path).unwrap();
        let b = load_or_create(&path).unwrap();
        assert_eq!(a.public(), b.public());

        // Sealed on disk, not the raw key.
        let on_disk = fs::read(&path).unwrap();
        assert!(on_disk.starts_with(MAGIC));
        assert_ne!(&on_disk[4..], &a.to_bytes()[..]);

        // Legacy plaintext files are migrated.
        fs::write(&path, a.to_bytes()).unwrap();
        assert_eq!(load_or_create(&path).unwrap().public(), a.public());
        assert!(fs::read(&path).unwrap().starts_with(MAGIC));

        let c = regenerate(&path).unwrap();
        assert_ne!(a.public(), c.public());

        fs::remove_dir_all(&dir).unwrap();
    }
}
