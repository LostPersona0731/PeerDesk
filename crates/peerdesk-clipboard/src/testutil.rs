//! Helpers shared by the tests: a recording `Events` and a throwaway folder.

use std::{
    path::{Path, PathBuf},
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

use crate::{Copied, Events, Picture};

/// A folder under the system temp folder that is deleted when dropped.
pub(crate) struct TempDir(PathBuf);

impl TempDir {
    pub(crate) fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "peerdesk-clipboard-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }

    pub(crate) fn path(&self) -> &Path {
        &self.0
    }

    /// Write a file (creating folders) under this directory.
    pub(crate) fn write(&self, rel: &str, bytes: &[u8]) {
        let path = self.0.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).expect("create folders");
        std::fs::write(path, bytes).expect("write file");
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Records every call. `fetch` hands out `folder`, or fails when it is `None`.
#[derive(Default)]
pub(crate) struct FakeEvents {
    pub folder: Mutex<Option<PathBuf>>,
    pub fetches: AtomicUsize,
    pub pasted: Mutex<Vec<(u64, bool)>>,
    pub copied: Mutex<Vec<Copied>>,
    pub replaced: AtomicUsize,
    pub pictures: Mutex<Vec<Picture>>,
    pub too_big: AtomicUsize,
    pub released: Mutex<Vec<u64>>,
    pub handed_out: AtomicUsize,
}

impl FakeEvents {
    pub(crate) fn with_folder(folder: &Path) -> Self {
        Self {
            folder: Mutex::new(Some(folder.to_owned())),
            ..Self::default()
        }
    }

    pub(crate) fn fetch_count(&self) -> usize {
        self.fetches.load(Ordering::SeqCst)
    }

    pub(crate) fn pasted_calls(&self) -> Vec<(u64, bool)> {
        self.pasted.lock().unwrap().clone()
    }
}

impl Events for FakeEvents {
    fn copied(&self, copied: Copied) {
        self.copied.lock().unwrap().push(copied);
    }

    fn replaced(&self) {
        self.replaced.fetch_add(1, Ordering::SeqCst);
    }

    fn fetch(&self, _id: u64) -> anyhow::Result<PathBuf> {
        self.fetches.fetch_add(1, Ordering::SeqCst);
        self.folder
            .lock()
            .unwrap()
            .clone()
            .ok_or_else(|| anyhow::anyhow!("the other side is gone"))
    }

    fn pasted(&self, id: u64, moved: bool) {
        self.pasted.lock().unwrap().push((id, moved));
    }

    fn released(&self, id: u64) {
        self.released.lock().unwrap().push(id);
    }

    fn handed_out(&self, _id: u64) {
        self.handed_out.fetch_add(1, Ordering::SeqCst);
    }

    fn picture(&self, picture: Picture) {
        self.pictures.lock().unwrap().push(picture);
    }

    fn picture_too_big(&self) {
        self.too_big.fetch_add(1, Ordering::SeqCst);
    }
}
