//! The Windows implementation.

mod offer;
mod picture;
mod recycle;
mod sharer;
#[cfg(test)]
mod testpaste;
mod thread;
mod watch;

pub(crate) use picture::read_clipboard_picture;
pub(crate) use recycle::recycle;
pub(crate) use sharer::filled_by_sharer;
pub(crate) use thread::Handle;
pub(crate) use watch::holds_files;
