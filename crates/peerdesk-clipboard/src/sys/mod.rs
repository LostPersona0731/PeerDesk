//! The Windows implementation.

mod offer;
mod recycle;
#[cfg(test)]
mod testpaste;
mod thread;
mod watch;

pub(crate) use recycle::recycle;
pub(crate) use thread::Handle;
