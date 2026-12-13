//! Large file transfer on top of `iroh-blobs`.
//!
//! - Files are hashed with BLAKE3 and verified chunk by chunk while streaming.
//! - Interrupted downloads resume: already-verified chunks stay in the store.
//! - Only peers we explicitly offered a transfer to can fetch, and only the
//!   hashes of that offer. Everything else is rejected by the provider.
//! - Optional bandwidth limit so screen sharing keeps priority.

mod limit;
mod names;

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use anyhow::{Context, Result, bail};
use iroh::{Endpoint, EndpointId};
use iroh_blobs::{
    BlobsProtocol, HashAndFormat,
    api::{
        TempTag,
        blobs::{AddPathOptions, ExportMode, ExportOptions, ImportMode},
        proto::BlobStatus,
        remote::GetProgressItem,
    },
    format::collection::Collection,
    provider::events::{
        AbortReason, ConnectMode, EventMask, EventSender, ObserveMode, ProviderMessage,
        RequestMode, ThrottleMode,
    },
    store::fs::FsStore,
};
use n0_future::StreamExt;

pub use iroh_blobs::{ALPN, Hash};
pub use names::sanitize_relative;

/// One file inside an offer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// Relative path with `/` separators.
    pub name: String,
    pub size: u64,
}

/// Files prepared for sending.
#[derive(Debug, Clone)]
pub struct Prepared {
    pub root: Hash,
    pub entries: Vec<Entry>,
    pub total_bytes: u64,
}

struct Offer {
    peer: EndpointId,
    /// Root plus every child hash; the only hashes this peer may request.
    hashes: HashSet<Hash>,
    /// Keeps the imported data alive while the offer exists.
    _tags: Vec<TempTag>,
}

#[derive(Default)]
struct Shared {
    offers: HashMap<Hash, Offer>,
    /// Provider connection id -> remote node.
    connections: HashMap<u64, EndpointId>,
}

/// File transfer service. Cheap to clone.
#[derive(Clone)]
pub struct Transfer {
    store: FsStore,
    endpoint: Endpoint,
    shared: Arc<Mutex<Shared>>,
    protocol: BlobsProtocol,
}

impl Transfer {
    /// Open (or create) the blob store in `dir`.
    /// `limit_bytes_per_sec` caps upload speed; `None` means unlimited.
    pub async fn open(
        endpoint: Endpoint,
        dir: &Path,
        limit_bytes_per_sec: Option<u64>,
    ) -> Result<Self> {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        let store = FsStore::load(dir)
            .await
            .map_err(|e| anyhow::anyhow!("opening blob store {}: {e}", dir.display()))?;
        let shared = Arc::new(Mutex::new(Shared::default()));
        let events = spawn_gatekeeper(shared.clone(), limit_bytes_per_sec);
        let protocol = BlobsProtocol::new(&store, Some(events));
        Ok(Self {
            store,
            endpoint,
            shared,
            protocol,
        })
    }

    /// Protocol handler to register on the router under [`iroh_blobs::ALPN`].
    pub fn protocol(&self) -> BlobsProtocol {
        self.protocol.clone()
    }

    /// Hash the given files/folders and allow `peer` (and only `peer`) to fetch them.
    /// Files are referenced in place, not copied.
    pub async fn prepare(&self, peer: EndpointId, paths: &[PathBuf]) -> Result<Prepared> {
        let mut files = Vec::new();
        for path in paths {
            let path = std::path::absolute(path)
                .with_context(|| format!("resolving {}", path.display()))?;
            names::collect(&path, &mut files)?;
        }
        if files.is_empty() {
            bail!("nothing to send");
        }

        let mut tags = Vec::with_capacity(files.len() + 1);
        let mut collection = Collection::default();
        let mut entries = Vec::with_capacity(files.len());
        let mut hashes = HashSet::new();
        for (name, path) in files {
            let size = std::fs::metadata(&path)
                .with_context(|| format!("reading {}", path.display()))?
                .len();
            let tag = self
                .store
                .blobs()
                .add_path_with_opts(AddPathOptions {
                    path: path.clone(),
                    format: iroh_blobs::BlobFormat::Raw,
                    mode: ImportMode::TryReference,
                })
                .temp_tag()
                .await
                .map_err(|e| anyhow::anyhow!("hashing {}: {e}", path.display()))?;
            hashes.insert(tag.hash());
            collection.push(name.clone(), tag.hash());
            entries.push(Entry { name, size });
            tags.push(tag);
        }
        let root_tag = collection
            .store(&self.store)
            .await
            .map_err(|e| anyhow::anyhow!("storing collection: {e}"))?;
        let root = root_tag.hash();
        hashes.insert(root);
        tags.push(root_tag);

        let total_bytes = entries.iter().map(|e| e.size).sum();
        self.shared.lock().unwrap().offers.insert(
            root,
            Offer {
                peer,
                hashes,
                _tags: tags,
            },
        );
        Ok(Prepared {
            root,
            entries,
            total_bytes,
        })
    }

    /// Stop serving an offer (cancelled or finished).
    pub fn revoke(&self, root: Hash) {
        self.shared.lock().unwrap().offers.remove(&root);
    }

    /// Bytes of this transfer already present locally (resume point).
    pub async fn local_bytes(&self, root: Hash) -> Result<u64> {
        let info = self
            .store
            .remote()
            .local(HashAndFormat::hash_seq(root))
            .await
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        Ok(info.local_bytes())
    }

    /// Most payload bytes a download of `entries` may legitimately bring.
    ///
    /// `GetProgressItem::Progress(n)` is the running total of payload bytes
    /// (verified leaf data, not the size headers or hashes) over the whole
    /// request, which includes the two blobs that describe the collection:
    /// the hash sequence (32 bytes per file plus one for the names blob) and
    /// the names blob (13 header bytes, a count and, per name, a length and
    /// the name). This adds that overhead, with the widest possible length
    /// prefixes, to the offered sizes.
    pub fn download_limit(entries: &[Entry]) -> u64 {
        // postcard writes lengths as varints: at most 10 bytes for a count and
        // 5 for a name shorter than 4 GiB.
        let overhead = entries.iter().fold(32 + 13 + 10, |sum: u64, e| {
            sum.saturating_add(32 + 5 + e.name.len() as u64)
        });
        entries
            .iter()
            .fold(overhead, |sum, e| sum.saturating_add(e.size))
    }

    /// Fetch an offer from `peer`, resuming from whatever is already stored.
    /// `on_progress` receives bytes downloaded in this run (excluding resumed bytes).
    /// The transfer is stopped once more than `limit` bytes arrive (see
    /// [`download_limit`](Self::download_limit)): the peer only gets to send
    /// what it offered.
    pub async fn download(
        &self,
        peer: EndpointId,
        root: Hash,
        limit: u64,
        mut on_progress: impl FnMut(u64),
    ) -> Result<()> {
        let conn = self
            .endpoint
            .connect(peer, iroh_blobs::ALPN)
            .await
            .context("connecting for file transfer")?;
        let mut stream = self
            .store
            .remote()
            .fetch(conn.clone(), HashAndFormat::hash_seq(root))
            .stream();
        while let Some(item) = stream.next().await {
            match item {
                GetProgressItem::Progress(n) => {
                    if n > limit {
                        conn.close(1u32.into(), b"too much data");
                        bail!("the peer sent more data than offered");
                    }
                    on_progress(n);
                }
                GetProgressItem::Done(_) => {
                    conn.close(0u32.into(), b"done");
                    return Ok(());
                }
                GetProgressItem::Error(e) => bail!("transfer failed: {e}"),
            }
        }
        bail!("transfer ended unexpectedly")
    }

    /// Write a completed download into `dest_dir`. Returns the written paths.
    /// Nothing is written unless the collection holds exactly the `offered`
    /// files (same names, same order, same sizes). Names are sanitized;
    /// existing files are never overwritten.
    ///
    /// Data that fails the check stays in the blob store: the store has no
    /// garbage collection and blobs cannot be deleted from outside iroh-blobs.
    pub async fn export(
        &self,
        root: Hash,
        offered: &[Entry],
        dest_dir: &Path,
    ) -> Result<Vec<PathBuf>> {
        let dest_dir = std::path::absolute(dest_dir)?;
        let collection = Collection::load(root, self.store.as_ref())
            .await
            .map_err(|e| anyhow::anyhow!("reading file list: {e}"))?;
        self.check_offered(&collection, offered).await?;
        let mut written = Vec::new();
        for (name, hash) in collection.iter() {
            let Some(rel) = sanitize_relative(name) else {
                tracing::warn!("skipping unsafe file name {name:?}");
                continue;
            };
            let target = names::unique_path(&dest_dir.join(rel));
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent)?;
            }
            self.store
                .blobs()
                .export_with_opts(ExportOptions {
                    hash: *hash,
                    mode: ExportMode::TryReference,
                    target: target.clone(),
                })
                .finish()
                .await
                .map_err(|e| anyhow::anyhow!("writing {}: {e}", target.display()))?;
            written.push(target);
        }
        Ok(written)
    }

    /// The collection must list the offered files and nothing else, and every
    /// blob must be complete in the store with the offered size.
    async fn check_offered(&self, collection: &Collection, offered: &[Entry]) -> Result<()> {
        const MISMATCH: &str = "the files received are not the ones offered";
        if collection.len() != offered.len() {
            bail!(MISMATCH);
        }
        for ((name, hash), want) in collection.iter().zip(offered) {
            if *name != want.name {
                bail!(MISMATCH);
            }
            match self.store.blobs().status(*hash).await {
                Ok(BlobStatus::Complete { size }) if size == want.size => {}
                _ => bail!(MISMATCH),
            }
        }
        Ok(())
    }

    pub async fn shutdown(&self) {
        if let Err(e) = self.store.shutdown().await {
            tracing::debug!("blob store shutdown: {e}");
        }
    }
}

/// Decides which provider requests are allowed and applies the upload limit.
fn spawn_gatekeeper(shared: Arc<Mutex<Shared>>, limit: Option<u64>) -> EventSender {
    let mask = EventMask {
        connected: ConnectMode::Intercept,
        get: RequestMode::Intercept,
        get_many: RequestMode::Disabled,
        push: RequestMode::Disabled,
        observe: ObserveMode::Disabled,
        throttle: if limit.is_some() {
            ThrottleMode::Intercept
        } else {
            ThrottleMode::None
        },
    };
    let bucket = limit.map(|rate| Arc::new(limit::Bucket::new(rate)));
    let (tx, mut rx) = EventSender::channel(64, mask);
    tokio::spawn(async move {
        while let Some(msg) = rx.recv().await {
            match msg {
                ProviderMessage::ClientConnected(msg) => {
                    let res = {
                        let mut s = shared.lock().unwrap();
                        match msg.endpoint_id {
                            Some(id) if s.offers.values().any(|o| o.peer == id) => {
                                s.connections.insert(msg.connection_id, id);
                                Ok(())
                            }
                            _ => Err(AbortReason::Permission),
                        }
                    };
                    msg.tx.send(res).await.ok();
                }
                ProviderMessage::ConnectionClosed(msg) => {
                    shared
                        .lock()
                        .unwrap()
                        .connections
                        .remove(&msg.connection_id);
                }
                ProviderMessage::GetRequestReceived(msg) => {
                    let res = {
                        let s = shared.lock().unwrap();
                        let peer = s.connections.get(&msg.connection_id);
                        let allowed = peer.is_some_and(|peer| {
                            s.offers
                                .values()
                                .any(|o| &o.peer == peer && o.hashes.contains(&msg.request.hash))
                        });
                        if allowed {
                            Ok(())
                        } else {
                            Err(AbortReason::Permission)
                        }
                    };
                    msg.tx.send(res).await.ok();
                }
                ProviderMessage::Throttle(msg) => {
                    if let Some(bucket) = bucket.clone() {
                        tokio::spawn(async move {
                            bucket.take(msg.size).await;
                            msg.tx.send(Ok(())).await.ok();
                        });
                    } else {
                        msg.tx.send(Ok(())).await.ok();
                    }
                }
                _ => {}
            }
        }
    });
    tx
}

/// Progress for display.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Progress {
    pub done_bytes: u64,
    pub total_bytes: u64,
    pub bytes_per_sec: u64,
}
