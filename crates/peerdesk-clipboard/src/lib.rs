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
#[cfg_attr(not(windows), allow(dead_code))]
mod picture;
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

/// Limits for pictures taken from or put on the clipboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PictureLimits {
    pub max_png_bytes: usize,
    pub max_pixels: u64,
    pub max_side: u32,
}

/// A picture read from the clipboard, as it lay there: see [`Picture::into_png`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Picture {
    /// PNG bytes as another program put them there. Not looked at yet.
    Png(Vec<u8>),
    /// 32-bit pixels, top row first, four bytes per pixel in the order B, G, R, A.
    Bgra {
        width: u32,
        height: u32,
        pixels: Vec<u8>,
    },
}

/// A picture as PNG bytes, with its size.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Png {
    pub width: u32,
    pub height: u32,
    pub bytes: Vec<u8>,
}

/// Pixels ready for the clipboard: top row first, B, G, R, A.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pixels {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

#[derive(Debug)]
pub enum PictureError {
    TooBig,
    Invalid(String),
}

pub use picture::{decode_png, encode_png};

/// Whether a relative name with '/' separators can be shown on the clipboard:
/// Windows allows 259 UTF-16 units there, folders included.
pub fn name_fits(name: &str) -> bool {
    layout::fits(name)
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
    /// Offer `id` is off the clipboard and no paste of it is left: nobody will
    /// read the folder `fetch` returned any more. Called once per offer that
    /// was put on the clipboard, on any thread: must return quickly.
    fn released(&self, _id: u64) {}
    /// A program took the files of offer `id` by their paths in the folder
    /// `fetch` returned, and may read them at any later time, also after
    /// `released`. Called at most once per offer: must return quickly.
    fn handed_out(&self, _id: u64) {}
    /// A program asked for the paths of offer `id` and got none, because the
    /// files take long to arrive. They keep coming: pasting again later works.
    /// Must return quickly.
    fn not_here_yet(&self, _id: u64) {}
    /// The user copied a picture on this computer, with no text and no files
    /// beside it. Never called for a picture this crate put on the clipboard
    /// itself. Runs on the clipboard thread: must return quickly (hand the
    /// picture to another thread).
    fn picture(&self, _picture: Picture) {}
    /// The copied picture is over the limits and was not read.
    fn picture_too_big(&self) {}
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
    /// is there. `cut` makes a paste target treat it as a move. A paste of
    /// earlier files that already asked for their content runs on.
    pub fn offer(&self, id: u64, files: Vec<RemoteFile>, cut: bool) -> anyhow::Result<()> {
        self.0.offer(id, files, cut)
    }

    /// From now on, pictures copied on this computer are reported through
    /// [`Events::picture`]. Until this is called nothing changes.
    pub fn watch_pictures(&self, limits: PictureLimits) {
        self.0.watch_pictures(limits);
    }

    /// Put a picture on this computer's clipboard, replacing what is there (our
    /// offered files included): the PNG bytes as they are, and the pixels in the
    /// format other programs read.
    pub fn set_picture(&self, png: Vec<u8>, pixels: Pixels) -> anyhow::Result<()> {
        self.0.set_picture(png, pixels)
    }

    /// Take our files off the clipboard if they are still there, because the
    /// other side holds something else now. A paste that already asked for
    /// their content runs on, as it does when something is copied here.
    pub fn withdraw(&self) {
        self.0.withdraw();
    }

    /// Take our files off the clipboard if they are still there; every paste
    /// waiting for content fails, of earlier offers too.
    pub fn clear(&self) {
        self.0.clear();
    }
}

/// The picture on the clipboard right now, read the way the watcher reads it.
/// `Ok(None)` when there is none (or text lies beside it). For the `clip_tool` example.
#[doc(hidden)]
pub fn read_clipboard_picture(limits: PictureLimits) -> Result<Option<Picture>, PictureError> {
    sys::read_clipboard_picture(limits)
}

/// Whether files copied on this computer are on the clipboard right now, whatever
/// else lies beside them. Some programs put the path there too, as text.
pub fn holds_files() -> bool {
    sys::holds_files()
}

/// Whether the clipboard was last filled by another program that shares it
/// between computers. What it puts there was copied on some other computer,
/// often the very peer, so it must not be sent on as a copy made here.
pub fn filled_by_sharer() -> bool {
    sys::filled_by_sharer()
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
