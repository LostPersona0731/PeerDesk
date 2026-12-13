//! Files on the clipboard, shared between the two sides of a session.
//!
//! When the user copies files on the other computer, this computer's clipboard
//! shows them as "virtual files": Explorer and other programs see the names
//! and sizes at once, and the content is only fetched when somebody pastes
//! (the same way Windows Remote Desktop does it). In the other direction the
//! crate reports files the user copied or cut on this computer.
//!
//! The crate knows nothing about the network. The caller supplies an
//! [`Events`] implementation that gets told about copies, is asked to fetch
//! the content when a paste happens, and is told when a paste has finished.

#[cfg_attr(not(windows), allow(dead_code))]
mod layout;
#[cfg(all(test, windows))]
mod testutil;

#[cfg(windows)]
mod sys;
#[cfg(not(windows))]
#[path = "stub.rs"]
mod sys;

use std::{path::PathBuf, sync::Arc};

/// One file the other side copied. `name` is a relative path with '/'
/// separators that the caller has already checked (no "..", no drive, no
/// reserved names).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteFile {
    pub name: String,
    pub size: u64,
}

/// Files the user copied or cut on this computer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Copied {
    pub paths: Vec<PathBuf>,
    pub cut: bool,
}

/// What the clipboard tells the rest of the program.
pub trait Events: Send + Sync + 'static {
    /// The user copied or cut files on this computer. Never called for files
    /// this crate put on the clipboard itself. Must return quickly.
    fn copied(&self, copied: Copied);
    /// The clipboard changed and now holds neither files copied on this
    /// computer nor files this crate put there (text, a picture, nothing,
    /// virtual files of another program), so what was copied here before is no
    /// longer on it. Not called when the clipboard could not be read, nor
    /// while our own files are still on it, nor for a change this crate made
    /// itself by clearing. Runs on the clipboard thread like `copied`: must
    /// return quickly.
    fn replaced(&self);
    /// Somebody is pasting offer `id`: make its files local and return the
    /// folder holding them under their announced names. Called at most once
    /// per offer, on a worker thread; may take minutes.
    fn fetch(&self, id: u64) -> anyhow::Result<PathBuf>;
    /// A paste of offer `id` ended well. `moved`: the files had been cut and
    /// the paste took them, so the originals should now go. Called at most
    /// once per offer with `moved = true`. Must return quickly.
    fn pasted(&self, id: u64, moved: bool);
}

/// Handle to the clipboard thread. Dropping it clears our files from the
/// clipboard, stops the thread and waits for it.
///
/// Do not call its methods from inside an [`Events`] callback that runs on
/// the clipboard thread (`copied` and `pasted`): they wait for that thread.
pub struct ClipFiles(sys::Handle);

impl ClipFiles {
    /// Start the clipboard thread (watches for copied files, owns offered ones).
    pub fn start(events: Arc<dyn Events>) -> anyhow::Result<Self> {
        Ok(Self(sys::Handle::start(events)?))
    }

    /// Put the other side's files on this computer's clipboard, replacing what
    /// is there. `cut` makes a paste target treat it as a move.
    pub fn offer(&self, id: u64, files: Vec<RemoteFile>, cut: bool) -> anyhow::Result<()> {
        self.0.offer(id, files, cut)
    }

    /// Take our files off the clipboard if they are still there; pastes
    /// waiting for content fail.
    pub fn clear(&self) {
        self.0.clear();
    }
}

/// Move files or folders to the Recycle Bin, with no window and never for good.
/// Windows itself deletes for good, silently, what does not fit the bin, so every
/// file first gets a second name (a hard link) in a hidden `.peerdesk-keep-*` folder
/// next to the item, and is linked back to its place if the original name was
/// destroyed instead of moved. Left alone and named in the error: items not on a
/// fixed local drive, no longer there, holding a link or junction, with more than
/// 2000 files, or on a drive without hard links. Folders that were destroyed come
/// back with their files, but not with their times and attributes. The others are
/// still handled.
pub fn recycle(paths: &[PathBuf]) -> anyhow::Result<()> {
    sys::recycle(paths)
}
