//! Troubleshooting log: what PeerDesk does, written to
//! `%LOCALAPPDATA%\PeerDesk\logs\peerdesk.log` while the setting is on, so it
//! can go along with a bug report. Only PeerDesk's own messages, with IP
//! addresses blanked out; nothing at all while incognito. The file before
//! the current one is kept as `peerdesk.old.log`.

use std::{
    fs::{File, OpenOptions},
    io::Write,
    path::PathBuf,
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

/// A new file is started beyond this size.
const MAX_BYTES: u64 = 5 * 1024 * 1024;

struct LogFile {
    on: AtomicBool,
    paused: AtomicBool,
    /// The open file and its size.
    file: Mutex<Option<(File, u64)>>,
}

static LOG: LogFile = LogFile {
    on: AtomicBool::new(false),
    paused: AtomicBool::new(false),
    file: Mutex::new(None),
};

pub fn dir() -> PathBuf {
    peerdesk_net::identity::default_data_dir().join("logs")
}

/// The setting: write the log or not.
pub fn enable(on: bool) {
    let was = LOG.on.swap(on, Ordering::Relaxed);
    if !on {
        LOG.file.lock().unwrap().take();
    } else if !was {
        tracing::info!("log on, PeerDesk {}", env!("CARGO_PKG_VERSION"));
    }
}

/// Incognito: write nothing until it ends.
pub fn pause(paused: bool) {
    LOG.paused.store(paused, Ordering::Relaxed);
    if paused {
        LOG.file.lock().unwrap().take();
    }
}

/// Where tracing writes one formatted event at a time.
pub struct Line;

impl Write for Line {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        LOG.write(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl LogFile {
    fn write(&self, buf: &[u8]) {
        if !self.on.load(Ordering::Relaxed) || self.paused.load(Ordering::Relaxed) {
            return;
        }
        let line = scrub(&String::from_utf8_lossy(buf));
        let mut slot = self.file.lock().unwrap();
        if slot
            .as_ref()
            .is_some_and(|(_, len)| len + line.len() as u64 > MAX_BYTES)
        {
            // Closed first: Windows does not move an open file.
            slot.take();
            let dir = dir();
            let _ = std::fs::rename(dir.join("peerdesk.log"), dir.join("peerdesk.old.log"));
        }
        if slot.is_none() {
            *slot = open();
        }
        if let Some((f, len)) = slot.as_mut()
            && f.write_all(line.as_bytes()).is_ok()
        {
            *len += line.len() as u64;
        }
    }
}

fn open() -> Option<(File, u64)> {
    let dir = dir();
    std::fs::create_dir_all(&dir).ok()?;
    let f = OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("peerdesk.log"))
        .ok()?;
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    Some((f, len))
}

/// Blank out IP addresses (and their ports): the file can then be shared
/// without telling where either computer is.
fn scrub(line: &str) -> String {
    let b = line.as_bytes();
    let mut out = String::with_capacity(line.len());
    let (mut i, mut copied) = (0, 0);
    while i < b.len() {
        // Only where a word starts: "v1.2.3.4" is no address.
        let starts = i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b".:_".contains(&b[i - 1]));
        let c = b[i];
        if !(starts && (c.is_ascii_hexdigit() || c == b'[' || c == b':')) {
            i += 1;
            continue;
        }
        let len = b[i..]
            .iter()
            .position(|c| !(c.is_ascii_hexdigit() || b".:[]".contains(c)))
            .unwrap_or(b.len() - i);
        let word = &line[i..i + len];
        // The longest piece that is an address: "1.2.3.4:56." is "1.2.3.4:56".
        match (1..=word.len()).rev().find(|&n| is_ip(&word[..n])) {
            Some(n) => {
                out.push_str(&line[copied..i]);
                out.push_str("<ip>");
                i += n;
                copied = i;
            }
            None => i += len.max(1),
        }
    }
    out.push_str(&line[copied..]);
    out
}

fn is_ip(s: &str) -> bool {
    s.parse::<std::net::SocketAddr>().is_ok() || s.parse::<std::net::IpAddr>().is_ok()
}

#[cfg(test)]
mod tests {
    use super::scrub;

    #[test]
    fn addresses_are_blanked_and_the_rest_stays() {
        assert_eq!(
            scrub("direct to 192.168.1.20:51820, then 10.0.0.5."),
            "direct to <ip>, then <ip>."
        );
        assert_eq!(
            scrub("via [2001:db8::1]:443 and fe80::1%3"),
            "via <ip> and <ip>%3"
        );
        assert_eq!(scrub("V4(127.0.0.1:9)"), "V4(<ip>)");
        let kept = "2026-12-10T12:34:56.789Z INFO peerdesk_app_lib::core: PeerDesk 0.6.2, 1048576 bytes, node a1b2c3d4 up";
        assert_eq!(scrub(kept), kept);
        assert_eq!(scrub(""), "");
        assert_eq!(scrub("ünicode 1.2.3.4 ğ"), "ünicode <ip> ğ");
    }
}
