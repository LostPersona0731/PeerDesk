//! Stand-in for systems without a Windows clipboard: everything is a no-op
//! except `start`, which says so.

use std::{path::PathBuf, sync::Arc};

use crate::{Events, Picture, PictureError, PictureLimits, Pixels, RemoteFile};

pub(crate) struct Handle;

impl Handle {
    pub(crate) fn start(_events: Arc<dyn Events>) -> anyhow::Result<Self> {
        anyhow::bail!("not supported on this system")
    }
    pub(crate) fn offer(
        &self,
        _id: u64,
        _files: Vec<RemoteFile>,
        _cut: bool,
    ) -> anyhow::Result<()> {
        Ok(())
    }
    pub(crate) fn withdraw(&self) {}

    pub(crate) fn clear(&self) {}
    pub(crate) fn watch_pictures(&self, _limits: PictureLimits) {}
    pub(crate) fn set_picture(&self, _png: Vec<u8>, _pixels: Pixels) -> anyhow::Result<()> {
        Ok(())
    }
}

pub(crate) fn read_clipboard_picture(
    _limits: PictureLimits,
) -> Result<Option<Picture>, PictureError> {
    Ok(None)
}

pub(crate) fn holds_files() -> bool {
    false
}

pub(crate) fn filled_by_sharer() -> bool {
    false
}

pub(crate) fn recycle(_paths: &[PathBuf]) -> anyhow::Result<()> {
    Ok(())
}
