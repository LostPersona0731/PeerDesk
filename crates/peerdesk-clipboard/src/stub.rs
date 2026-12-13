//! Stand-in for systems without a Windows clipboard: everything is a no-op
//! except `start`, which says so.

use std::{path::PathBuf, sync::Arc};

use crate::{Events, RemoteFile};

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
    pub(crate) fn clear(&self) {}
}

pub(crate) fn recycle(_paths: &[PathBuf]) -> anyhow::Result<()> {
    Ok(())
}
