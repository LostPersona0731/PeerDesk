//! Connection passwords and request rate limits.
//!
//! - One-time password: 6 random digits, new on every start and after each
//!   successful use.
//! - Permanent password: optional, stored as an Argon2id hash (PHC string).
//! - Rate limits: per peer ID (stops prompt spam) and globally for wrong
//!   passwords (stops brute force with throwaway IDs).
//!
//! The approval dialog is always required on top of the password.

use std::{
    collections::{HashMap, VecDeque},
    fs,
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use argon2::{Argon2, PasswordHash, PasswordHasher, PasswordVerifier, password_hash::SaltString};
use peerdesk_proto::RejectReason;

use crate::NodeId;

const WINDOW: Duration = Duration::from_secs(60);
/// Connection requests one peer ID may make per minute.
const PER_PEER_REQUESTS: usize = 5;
/// Connection requests from everyone together per minute.
const GLOBAL_REQUESTS: usize = 30;
/// Wrong passwords from everyone together per minute.
const GLOBAL_FAILURES: usize = 10;

const PASSWORD_FILE: &str = "password";

pub struct Security {
    require_password: bool,
    permanent: Option<String>,
    state: Mutex<State>,
}

struct State {
    one_time: String,
    requests: HashMap<NodeId, VecDeque<Instant>>,
    all_requests: VecDeque<Instant>,
    failures: VecDeque<Instant>,
}

impl Security {
    /// `config_dir` holds the permanent password hash, if one was set.
    pub fn load(config_dir: &Path, require_password: bool) -> Result<Self> {
        let permanent = match fs::read_to_string(password_path(config_dir)) {
            Ok(s) => Some(s.trim().to_owned()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e).context("reading permanent password"),
        };
        if let Some(phc) = &permanent {
            PasswordHash::new(phc).map_err(|e| anyhow::anyhow!("corrupt password file: {e}"))?;
        }
        Ok(Self {
            require_password,
            permanent,
            state: Mutex::new(State {
                one_time: new_one_time()?,
                requests: HashMap::new(),
                all_requests: VecDeque::new(),
                failures: VecDeque::new(),
            }),
        })
    }

    pub fn require_password(&self) -> bool {
        self.require_password
    }

    pub fn has_permanent_password(&self) -> bool {
        self.permanent.is_some()
    }

    /// Current one-time password (changes after each successful use).
    pub fn one_time_password(&self) -> String {
        self.state.lock().unwrap().one_time.clone()
    }

    /// Decide whether a connection request may reach the approval dialog.
    pub fn check(&self, peer: NodeId, password: Option<&str>) -> Result<(), RejectReason> {
        let now = Instant::now();
        let mut st = self.state.lock().unwrap();

        let per_peer = st.requests.entry(peer).or_default();
        prune(per_peer, now);
        if per_peer.len() >= PER_PEER_REQUESTS {
            return Err(RejectReason::RateLimited);
        }
        per_peer.push_back(now);
        prune(&mut st.all_requests, now);
        if st.all_requests.len() >= GLOBAL_REQUESTS {
            return Err(RejectReason::RateLimited);
        }
        st.all_requests.push_back(now);
        st.requests.retain(|_, q| !q.is_empty());

        if !self.require_password {
            return Ok(());
        }
        prune(&mut st.failures, now);
        if st.failures.len() >= GLOBAL_FAILURES {
            return Err(RejectReason::RateLimited);
        }
        let Some(password) = password else {
            return Err(RejectReason::PasswordRequired);
        };

        if constant_time_eq(password.trim().as_bytes(), st.one_time.as_bytes()) {
            // Single use: the next connection needs the new one.
            if let Ok(next) = new_one_time() {
                st.one_time = next;
            }
            return Ok(());
        }
        if let Some(phc) = &self.permanent
            && let Ok(hash) = PasswordHash::new(phc)
            && Argon2::default()
                .verify_password(password.as_bytes(), &hash)
                .is_ok()
        {
            return Ok(());
        }
        st.failures.push_back(now);
        Err(RejectReason::WrongPassword)
    }
}

/// Store a new permanent password (Argon2id hash only).
pub fn set_permanent_password(config_dir: &Path, password: &str) -> Result<()> {
    anyhow::ensure!(
        password.chars().count() >= 8,
        "password must be at least 8 characters"
    );
    let mut salt = [0u8; 16];
    getrandom::fill(&mut salt).map_err(|e| anyhow::anyhow!("random: {e}"))?;
    let salt = SaltString::encode_b64(&salt).map_err(|e| anyhow::anyhow!("salt: {e}"))?;
    let phc = Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map_err(|e| anyhow::anyhow!("hashing password: {e}"))?
        .to_string();
    fs::create_dir_all(config_dir)?;
    let path = password_path(config_dir);
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, phc)?;
    fs::rename(&tmp, &path).with_context(|| format!("saving {}", path.display()))?;
    Ok(())
}

/// Remove the permanent password. Returns `false` if none was set.
pub fn clear_permanent_password(config_dir: &Path) -> Result<bool> {
    match fs::remove_file(password_path(config_dir)) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

fn password_path(config_dir: &Path) -> PathBuf {
    config_dir.join(PASSWORD_FILE)
}

fn new_one_time() -> Result<String> {
    let mut b = [0u8; 4];
    getrandom::fill(&mut b).map_err(|e| anyhow::anyhow!("random: {e}"))?;
    Ok(format!("{:06}", u32::from_le_bytes(b) % 1_000_000))
}

fn prune(q: &mut VecDeque<Instant>, now: Instant) {
    while q.front().is_some_and(|t| now.duration_since(*t) > WINDOW) {
        q.pop_front();
    }
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn peer(n: u8) -> NodeId {
        iroh::SecretKey::from_bytes(&[n; 32]).public()
    }

    fn temp_dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("peerdesk-sec-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn no_password_mode_only_rate_limits() {
        let s = Security::load(&temp_dir("open"), false).unwrap();
        for _ in 0..PER_PEER_REQUESTS {
            assert_eq!(s.check(peer(1), None), Ok(()));
        }
        assert_eq!(s.check(peer(1), None), Err(RejectReason::RateLimited));
        assert_eq!(s.check(peer(2), None), Ok(()));
    }

    #[test]
    fn one_time_password_is_single_use() {
        let s = Security::load(&temp_dir("otp"), true).unwrap();
        let otp = s.one_time_password();
        assert_eq!(otp.len(), 6);
        assert_eq!(s.check(peer(1), None), Err(RejectReason::PasswordRequired));
        assert_eq!(
            s.check(peer(1), Some("nope")),
            Err(RejectReason::WrongPassword)
        );
        assert_eq!(s.check(peer(1), Some(&otp)), Ok(()));
        assert_ne!(s.one_time_password(), otp);
        assert_eq!(
            s.check(peer(2), Some(&otp)),
            Err(RejectReason::WrongPassword)
        );
    }

    #[test]
    fn permanent_password_and_brute_force_limit() {
        let dir = temp_dir("perm");
        set_permanent_password(&dir, "çok gizli parola").unwrap();
        let s = Security::load(&dir, true).unwrap();
        assert!(s.has_permanent_password());
        assert_eq!(s.check(peer(1), Some("çok gizli parola")), Ok(()));
        // Fresh IDs do not help an attacker: failures are counted globally.
        for i in 0..GLOBAL_FAILURES as u8 {
            assert_eq!(
                s.check(peer(10 + i), Some("yanlış")),
                Err(RejectReason::WrongPassword)
            );
        }
        assert_eq!(
            s.check(peer(99), Some("çok gizli parola")),
            Err(RejectReason::RateLimited)
        );
        assert!(clear_permanent_password(&dir).unwrap());
        fs::remove_dir_all(&dir).unwrap();
    }
}
