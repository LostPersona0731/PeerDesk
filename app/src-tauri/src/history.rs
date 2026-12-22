//! Connection history: every session and connection request, with what
//! happened in it (permission changes, files and where they were saved).
//! Kept only on this computer, in `%LOCALAPPDATA%\PeerDesk\history.json`,
//! never while incognito, and only until the user clears it.

use std::path::{Path, PathBuf};

use peerdesk_proto::{FileEntry, Permissions};
use serde::{Deserialize, Serialize};

use crate::core::Role;

/// The oldest entries go beyond this many.
const MAX_ENTRIES: usize = 5000;
/// Events kept for one connection. The other side adds to them (file offers,
/// changed permissions), and must not be able to grow the file without end.
const MAX_EVENTS: usize = 1000;
/// Files named per transfer; the rest are only counted.
const MAX_FILES: usize = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    /// A session took place.
    Session,
    /// Host: we turned the request down. Viewer: they turned ours down.
    Declined,
    /// Host: they gave up before anyone answered.
    Missed,
    /// Viewer: no session (not allowed, too many tries...); see `reason`.
    Failed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    /// Unique in the file: the start in ms, moved past the previous entry.
    pub id: u64,
    /// Host: they connected to us. Viewer: we connected to them.
    pub role: Role,
    pub peer: String,
    /// The name the peer introduced itself with, if any.
    #[serde(default)]
    pub peer_name: String,
    pub outcome: Outcome,
    /// Unix seconds.
    pub started: u64,
    /// Unix seconds; 0 while it runs, and for good if PeerDesk stopped
    /// before the session ended.
    #[serde(default)]
    pub ended: u64,
    /// Session: "disconnected" (ended here), "peer disconnected" or the error
    /// that ended it. Failed request: the error code ("not_allowed"...).
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub requested: Permissions,
    #[serde(default)]
    pub granted: Permissions,
    /// Let in without asking (unattended access).
    #[serde(default)]
    pub unattended: bool,
    #[serde(default)]
    pub events: Vec<Event>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Event {
    /// Unix seconds.
    pub at: u64,
    #[serde(flatten)]
    pub what: What,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum What {
    /// The host changed what the viewer may do.
    Permissions { granted: Permissions },
    /// Files offered one way or the other, and what became of them.
    Files(Files),
    /// The viewer took a screenshot, allowed by this side.
    Screenshot,
    /// The viewer began to record, allowed by this side.
    Recording,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Dir {
    /// We received them.
    In,
    /// We sent them.
    Out,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileState {
    Offered,
    Accepted,
    Done,
    Declined,
    Cancelled,
    Failed,
    /// The session ended first.
    Interrupted,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Files {
    pub dir: Dir,
    /// The offer's id within its session.
    pub offer: u64,
    pub files: Vec<File>,
    /// Files beyond the ones listed.
    #[serde(default)]
    pub more: usize,
    pub total: u64,
    pub state: FileState,
    /// Received ones: the folder they go to.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub folder: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct File {
    pub name: String,
    pub size: u64,
    /// Received ones: where it was saved. The name may differ from the one
    /// offered, as nothing is ever overwritten.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

impl Entry {
    /// A new entry starting now (its id is given when it is added).
    pub fn new(role: Role, peer: &str, peer_name: Option<&str>, outcome: Outcome) -> Self {
        let now = now();
        Self {
            id: 0,
            role,
            peer: peer.to_string(),
            peer_name: peer_name.unwrap_or_default().to_string(),
            outcome,
            started: now,
            // Only a session lasts.
            ended: if outcome == Outcome::Session { 0 } else { now },
            reason: String::new(),
            requested: Permissions::default(),
            granted: Permissions::default(),
            unattended: false,
            events: Vec::new(),
        }
    }

    pub fn push(&mut self, what: What) {
        if self.events.len() < MAX_EVENTS {
            self.events.push(Event { at: now(), what });
        }
    }

    /// The files offered as `offer` going `dir`.
    pub fn files_mut(&mut self, dir: Dir, offer: u64) -> Option<&mut Files> {
        self.events
            .iter_mut()
            .rev()
            .find_map(|e| match &mut e.what {
                What::Files(f) if f.dir == dir && f.offer == offer => Some(f),
                _ => None,
            })
    }

    /// The session ended now, for `reason`; what was still under way stopped.
    pub fn finish(&mut self, reason: &str) {
        self.ended = now();
        self.reason = reason.to_string();
        for e in &mut self.events {
            if let What::Files(f) = &mut e.what {
                f.set(FileState::Interrupted);
            }
        }
    }
}

impl Files {
    pub fn new(dir: Dir, offer: u64, files: &[FileEntry], total: u64) -> Self {
        Self {
            dir,
            offer,
            files: files
                .iter()
                .take(MAX_FILES)
                .map(|f| File {
                    name: f.name.clone(),
                    size: f.size,
                    path: None,
                })
                .collect(),
            more: files.len().saturating_sub(MAX_FILES),
            total,
            state: FileState::Offered,
            folder: String::new(),
        }
    }

    /// Move on to `state`, unless it already came to an end (done, declined...).
    pub fn set(&mut self, state: FileState) {
        if matches!(self.state, FileState::Offered | FileState::Accepted) {
            self.state = state;
        }
    }

    /// Received: where each file was written, in the order offered.
    pub fn saved(&mut self, paths: &[PathBuf]) {
        // Unsafe names are skipped when saving: then the order says nothing.
        if paths.len() != self.files.len() + self.more {
            return;
        }
        for (f, p) in self.files.iter_mut().zip(paths) {
            f.path = Some(p.display().to_string());
        }
    }
}

pub struct History {
    path: PathBuf,
    entries: Vec<Entry>,
}

fn default_path() -> PathBuf {
    peerdesk_net::identity::default_data_dir().join("history.json")
}

impl History {
    pub fn load() -> Self {
        Self::load_from(default_path())
    }

    fn load_from(path: PathBuf) -> Self {
        let entries = match std::fs::read(&path) {
            Ok(bytes) => match serde_json::from_slice::<Vec<serde_json::Value>>(&bytes) {
                // One unreadable entry (from a newer version, say) costs only itself.
                Ok(list) => list
                    .into_iter()
                    .filter_map(|v| serde_json::from_value(v).ok())
                    .collect(),
                Err(e) => {
                    // Keep the damaged file for a look instead of overwriting it.
                    tracing::warn!("history unreadable, starting over: {e}");
                    let _ = std::fs::rename(&path, path.with_extension("bad.json"));
                    Vec::new()
                }
            },
            Err(_) => Vec::new(),
        };
        Self { path, entries }
    }

    /// Oldest first.
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// Add `e` and save; returns its id.
    pub fn add(&mut self, mut e: Entry) -> u64 {
        let last = self.entries.last().map_or(0, |l| l.id);
        e.id = now_ms().max(last + 1);
        let id = e.id;
        self.entries.push(e);
        if self.entries.len() > MAX_ENTRIES {
            let extra = self.entries.len() - MAX_ENTRIES;
            self.entries.drain(..extra);
        }
        self.save();
        id
    }

    /// Change entry `id` and save; false when it is gone (cleared).
    pub fn update(&mut self, id: u64, f: impl FnOnce(&mut Entry)) -> bool {
        let Some(e) = self.entries.iter_mut().rev().find(|e| e.id == id) else {
            return false;
        };
        f(e);
        self.save();
        true
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        match std::fs::remove_file(&self.path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => tracing::warn!("clearing history: {e}"),
        }
    }

    fn save(&self) {
        if let Err(e) = write(&self.path, &self.entries) {
            tracing::warn!("saving history: {e:#}");
        }
    }
}

fn write(path: &Path, entries: &[Entry]) -> anyhow::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, serde_json::to_vec(entries)?)?;
    std::fs::rename(tmp, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("peerdesk-history-{name}-{}", now_ms()));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("history.json")
    }

    fn offer(names: &[&str]) -> Vec<FileEntry> {
        names
            .iter()
            .map(|n| FileEntry {
                name: n.to_string(),
                size: 10,
            })
            .collect()
    }

    #[test]
    fn a_session_with_files_comes_back_as_it_was() {
        let path = temp("roundtrip");
        let mut h = History::load_from(path.clone());
        let mut e = Entry::new(Role::Host, "abc", Some("Salon"), Outcome::Session);
        e.granted = Permissions::FULL;
        let id = h.add(e);
        h.update(id, |e| {
            e.push(What::Permissions {
                granted: Permissions::default(),
            });
            let mut f = Files::new(Dir::In, 3, &offer(&["a.txt", "b.txt"]), 20);
            f.folder = "C:\\Downloads".into();
            e.push(What::Files(f));
        });
        h.update(id, |e| {
            let f = e.files_mut(Dir::In, 3).unwrap();
            f.saved(&[
                PathBuf::from("C:\\Downloads\\a.txt"),
                PathBuf::from("C:\\Downloads\\b (1).txt"),
            ]);
            f.set(FileState::Done);
            e.finish("peer disconnected");
        });

        let back = History::load_from(path.clone());
        assert_eq!(back.entries(), h.entries());
        let e = &back.entries()[0];
        assert_eq!(e.peer_name, "Salon");
        assert_eq!(e.reason, "peer disconnected");
        assert!(e.ended >= e.started);
        let What::Files(f) = &e.events[1].what else {
            panic!("files expected")
        };
        assert_eq!(f.state, FileState::Done, "finishing keeps what was done");
        assert_eq!(f.files[1].path.as_deref(), Some("C:\\Downloads\\b (1).txt"));
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn what_was_under_way_is_interrupted_and_ends_stay() {
        let mut e = Entry::new(Role::Viewer, "abc", None, Outcome::Session);
        e.push(What::Files(Files::new(Dir::Out, 1, &offer(&["a"]), 10)));
        e.push(What::Files(Files::new(Dir::Out, 2, &offer(&["b"]), 10)));
        e.files_mut(Dir::Out, 2).unwrap().set(FileState::Declined);
        e.finish("disconnected");
        assert_eq!(
            e.files_mut(Dir::Out, 1).unwrap().state,
            FileState::Interrupted
        );
        assert_eq!(e.files_mut(Dir::Out, 2).unwrap().state, FileState::Declined);
        // A request that was turned down ends as it starts.
        let d = Entry::new(Role::Host, "abc", None, Outcome::Declined);
        assert_eq!(d.ended, d.started);
    }

    #[test]
    fn long_lists_are_counted_and_paths_only_kept_when_they_line_up() {
        let names: Vec<String> = (0..MAX_FILES + 5).map(|i| format!("{i}.txt")).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let mut f = Files::new(Dir::In, 1, &offer(&names), 0);
        assert_eq!((f.files.len(), f.more), (MAX_FILES, 5));
        // One was skipped while saving: no guessing which is which.
        let paths: Vec<PathBuf> = (0..MAX_FILES + 4)
            .map(|i| PathBuf::from(format!("{i}")))
            .collect();
        f.saved(&paths);
        assert!(f.files.iter().all(|f| f.path.is_none()));
        let paths: Vec<PathBuf> = (0..MAX_FILES + 5)
            .map(|i| PathBuf::from(format!("{i}")))
            .collect();
        f.saved(&paths);
        assert_eq!(f.files[7].path.as_deref(), Some("7"));
    }

    #[test]
    fn oldest_go_first_and_ids_stay_unique() {
        let mut h = History {
            path: temp("cap"),
            entries: Vec::new(),
        };
        // Not saved to disk for each of these: only the cap matters here.
        for _ in 0..3 {
            h.entries
                .push(Entry::new(Role::Host, "x", None, Outcome::Missed));
        }
        h.entries.resize(
            MAX_ENTRIES,
            Entry::new(Role::Host, "x", None, Outcome::Missed),
        );
        h.entries[0].peer = "oldest".into();
        let a = h.add(Entry::new(Role::Viewer, "new", None, Outcome::Failed));
        let b = h.add(Entry::new(Role::Viewer, "new", None, Outcome::Failed));
        assert!(b > a);
        assert_eq!(h.entries().len(), MAX_ENTRIES);
        assert_ne!(h.entries()[0].peer, "oldest");
        h.clear();
        assert!(h.entries().is_empty());

        let mut e = Entry::new(Role::Host, "x", None, Outcome::Session);
        for _ in 0..MAX_EVENTS + 10 {
            e.push(What::Permissions {
                granted: Permissions::FULL,
            });
        }
        assert_eq!(e.events.len(), MAX_EVENTS);
        assert!(!h.path.exists());
        let _ = std::fs::remove_dir_all(h.path.parent().unwrap());
    }

    #[test]
    fn an_unreadable_entry_costs_only_itself() {
        let path = temp("lenient");
        let good =
            serde_json::to_value(Entry::new(Role::Host, "a", None, Outcome::Missed)).unwrap();
        let list = serde_json::json!([good, {"id": 5, "role": "martian"}]);
        std::fs::write(&path, list.to_string()).unwrap();
        assert_eq!(History::load_from(path.clone()).entries().len(), 1);
        std::fs::write(&path, "not json").unwrap();
        assert!(History::load_from(path.clone()).entries().is_empty());
        assert!(
            path.with_extension("bad.json").exists(),
            "the damaged file is kept"
        );
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }
}
