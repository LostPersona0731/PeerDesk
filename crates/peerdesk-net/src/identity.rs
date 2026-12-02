//! Persistent node identity.
//!
//! The secret key is stored as 32 raw bytes. TODO(Aşama 5): encrypt at rest
//! with DPAPI on Windows.

use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use iroh::SecretKey;

/// Default location: `%APPDATA%\PeerDesk\identity.key` (or `~/.config/peerdesk` elsewhere).
pub fn default_key_path() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .map(|p| p.join("PeerDesk"))
        .or_else(|| {
            std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config").join("peerdesk"))
        })
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("identity.key")
}

/// Default data directory: `%LOCALAPPDATA%PeerDesk` (or `~/.local/share/peerdesk`).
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

/// Load the key at `path`, creating a new one if it does not exist.
pub fn load_or_create(path: &Path) -> Result<SecretKey> {
    match fs::read(path) {
        Ok(bytes) => {
            let Ok(bytes) = <[u8; 32]>::try_from(bytes.as_slice()) else {
                bail!("corrupt identity file {}", path.display());
            };
            Ok(SecretKey::from_bytes(&bytes))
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
    f.write_all(&key.to_bytes())?;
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

        let c = regenerate(&path).unwrap();
        assert_ne!(a.public(), c.public());

        fs::remove_dir_all(&dir).unwrap();
    }
}
