//! Large file transfer on top of `iroh-blobs`.
//!
//! - Files are hashed with BLAKE3 and verified chunk by chunk while streaming.
//! - Every received transfer gets a blob store of its own, removed once its
//!   files are written. A download that was interrupted keeps its store, so
//!   it resumes (already-verified chunks stay), also after a restart. The
//!   three newest unfinished ones are kept, for a week at most.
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
pub use names::{BadName, Listing, list_limited, sanitize_relative, shown, still_exactly};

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

/// Stores of transfers being received, one per root.
#[derive(Default)]
struct Receiving {
    /// Roots with a download or an export running right now.
    busy: HashSet<Hash>,
    /// Kept after a failed or stopped download (to resume) and until export.
    stores: HashMap<Hash, FsStore>,
    /// The roots in `stores`, oldest first.
    order: Vec<Hash>,
    /// Roots whose download finished and whose files are about to be written:
    /// never discarded to make room for another transfer.
    complete: HashSet<Hash>,
}

/// Receive stores kept for resuming while nobody uses them. Creating one
/// more discards the oldest idle one.
const MAX_KEPT_RECEIVES: usize = 3;

/// How long an unfinished receive is kept for resuming, also across restarts.
const KEEP_RECEIVES_FOR: std::time::Duration = std::time::Duration::from_secs(7 * 24 * 60 * 60);

/// Whether a receive folder an earlier run left behind stays: it must be among
/// the `MAX_KEPT_RECEIVES` newest (`rank` 0 is the newest) and young enough.
fn keep_leftover(rank: usize, age: std::time::Duration) -> bool {
    rank < MAX_KEPT_RECEIVES && age < KEEP_RECEIVES_FOR
}

/// Remove what earlier runs left in `recv_dir` except what is worth resuming.
fn prune_leftovers(recv_dir: &Path) {
    let Ok(entries) = std::fs::read_dir(recv_dir) else {
        return;
    };
    let now = std::time::SystemTime::now();
    let mut found: Vec<(std::time::SystemTime, PathBuf)> = entries
        .flatten()
        .map(|e| {
            let modified = e
                .metadata()
                .and_then(|m| m.modified())
                .unwrap_or(std::time::UNIX_EPOCH);
            (modified, e.path())
        })
        .collect();
    found.sort_by_key(|(modified, _)| std::cmp::Reverse(*modified));
    for (rank, (modified, path)) in found.into_iter().enumerate() {
        let age = now.duration_since(modified).unwrap_or_default();
        if keep_leftover(rank, age) {
            continue;
        }
        let res = if path.is_dir() {
            std::fs::remove_dir_all(&path)
        } else {
            std::fs::remove_file(&path)
        };
        if let Err(e) = res {
            tracing::warn!("clearing {}: {e}", path.display());
        }
    }
}

/// Marks a root as busy until dropped, also when the caller gives up.
struct Busy {
    receiving: Arc<Mutex<Receiving>>,
    root: Hash,
}

impl Drop for Busy {
    fn drop(&mut self) {
        self.receiving.lock().unwrap().busy.remove(&self.root);
    }
}

/// File transfer service. Cheap to clone.
#[derive(Clone)]
pub struct Transfer {
    /// Serves our own offers. Received data never goes in here.
    store: FsStore,
    endpoint: Endpoint,
    shared: Arc<Mutex<Shared>>,
    protocol: BlobsProtocol,
    /// Holds one store per received transfer, `<root hex>` inside.
    recv_dir: PathBuf,
    receiving: Arc<Mutex<Receiving>>,
}

impl Transfer {
    /// Open the blob store in `dir`, which serves our offers. It always starts
    /// empty: a store an earlier run left there (recognised by its `blobs.db`)
    /// is removed first.
    /// Received transfers use stores of their own in `<dir>-recv`. Of what an
    /// earlier run left there, the three newest unfinished ones younger than
    /// a week stay (to resume when offered again); the rest is removed.
    /// `limit_bytes_per_sec` caps upload speed; `None` means unlimited.
    pub async fn open(
        endpoint: Endpoint,
        dir: &Path,
        limit_bytes_per_sec: Option<u64>,
    ) -> Result<Self> {
        let mut recv_name = dir.file_name().unwrap_or("blobs".as_ref()).to_os_string();
        recv_name.push("-recv");
        let recv_dir = dir.with_file_name(recv_name);
        prune_leftovers(&recv_dir);
        // The store only holds what can be made again (offers reference their
        // files in place and are prepared afresh), and older versions left
        // received data in it for good: start empty. Only a folder that holds
        // a store of ours is cleared, not whatever else a caller may pass.
        if dir.join("blobs.db").exists()
            && let Err(e) = std::fs::remove_dir_all(dir)
        {
            tracing::warn!("clearing {}: {e}", dir.display());
        }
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
            recv_dir,
            receiving: Arc::default(),
        })
    }

    /// Claim `root` for a download or an export; only one at a time.
    fn claim(&self, root: Hash) -> Result<Busy> {
        if !self.receiving.lock().unwrap().busy.insert(root) {
            bail!("this transfer is already being received");
        }
        Ok(Busy {
            receiving: self.receiving.clone(),
            root,
        })
    }

    /// The store of a received transfer, created on first use. The caller
    /// holds the claim on `root`, so nobody else creates it meanwhile.
    async fn receive_store(&self, root: Hash) -> Result<FsStore> {
        if let Some(store) = self.receiving.lock().unwrap().stores.get(&root) {
            return Ok(store.clone());
        }
        // Unfinished transfers would pile up otherwise: make room first.
        while let Some(old) = self.claim_oldest_idle() {
            let store = self
                .receiving
                .lock()
                .unwrap()
                .stores
                .get(&old.root)
                .cloned();
            if let Some(store) = store {
                self.discard_receive_store(old.root, store).await;
            }
        }
        let dir = self.recv_dir.join(root.to_hex());
        // A folder from an earlier run is reopened to resume. If it cannot be
        // loaded (the app may have died while writing), start it afresh once.
        let existed = dir.exists();
        std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
        let store = match FsStore::load(&dir).await {
            Ok(store) => store,
            Err(e) if existed => {
                tracing::warn!("starting {} afresh: {e}", dir.display());
                std::fs::remove_dir_all(&dir)
                    .with_context(|| format!("removing {}", dir.display()))?;
                std::fs::create_dir_all(&dir)
                    .with_context(|| format!("creating {}", dir.display()))?;
                FsStore::load(&dir)
                    .await
                    .map_err(|e| anyhow::anyhow!("opening blob store {}: {e}", dir.display()))?
            }
            Err(e) => bail!("opening blob store {}: {e}", dir.display()),
        };
        let mut receiving = self.receiving.lock().unwrap();
        receiving.stores.insert(root, store.clone());
        receiving.order.push(root);
        Ok(store)
    }

    /// Claim the oldest idle receive store, if `MAX_KEPT_RECEIVES` or more
    /// idle ones exist, so that it can be discarded.
    fn claim_oldest_idle(&self) -> Option<Busy> {
        let mut receiving = self.receiving.lock().unwrap();
        let idle: Vec<Hash> = receiving
            .order
            .iter()
            .filter(|r| !receiving.busy.contains(*r) && !receiving.complete.contains(*r))
            .copied()
            .collect();
        if idle.len() < MAX_KEPT_RECEIVES {
            return None;
        }
        let oldest = idle[0];
        receiving.busy.insert(oldest);
        Some(Busy {
            receiving: self.receiving.clone(),
            root: oldest,
        })
    }

    /// Shut down and delete the store of a received transfer. Windows may
    /// hold on to the files for a moment; if they stay, the next start
    /// clears them.
    async fn discard_receive_store(&self, root: Hash, store: FsStore) {
        {
            let mut receiving = self.receiving.lock().unwrap();
            receiving.stores.remove(&root);
            receiving.order.retain(|r| *r != root);
            receiving.complete.remove(&root);
        }
        if let Err(e) = store.shutdown().await {
            tracing::debug!("receive store shutdown: {e}");
        }
        drop(store);
        let dir = self.recv_dir.join(root.to_hex());
        let mut tries = 0;
        loop {
            match std::fs::remove_dir_all(&dir) {
                Ok(()) => break,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => break,
                Err(e) if tries < 20 => {
                    tries += 1;
                    tracing::debug!("removing {}: {e}, trying again", dir.display());
                    n0_future::time::sleep(std::time::Duration::from_millis(100)).await;
                }
                Err(e) => {
                    tracing::warn!("could not remove {}: {e}", dir.display());
                    break;
                }
            }
        }
    }

    /// Protocol handler to register on the router under [`iroh_blobs::ALPN`].
    pub fn protocol(&self) -> BlobsProtocol {
        self.protocol.clone()
    }

    /// Hash the given files/folders and allow `peer` (and only `peer`) to fetch them.
    /// Files are referenced in place, not copied. Fails with [`BadName`]
    /// when a file has a name the peer would refuse the whole offer for.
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
        // Said here, before minutes of hashing: the peer only says "no".
        if let Some((name, _)) = files.iter().find(|(n, _)| sanitize_relative(n).is_none()) {
            return Err(BadName(shown(name)).into());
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

    /// Bytes of this transfer already received and kept (resume point).
    pub async fn local_bytes(&self, root: Hash) -> Result<u64> {
        let store = self.receiving.lock().unwrap().stores.get(&root).cloned();
        let Some(store) = store else {
            return Ok(0);
        };
        let info = store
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

    /// Fetch an offer from `peer` into a store of its own for `root`,
    /// resuming from what an earlier failed or stopped download of the same
    /// root left there, also before a restart. Only the three newest
    /// unfinished transfers, no older than a week, are kept for that.
    /// `on_progress` receives bytes downloaded in this run (excluding resumed bytes).
    /// The transfer is stopped once more than `limit` bytes arrive (see
    /// [`download_limit`](Self::download_limit)): the peer only gets to send
    /// what it offered. Fails if the same root is being received already.
    pub async fn download(
        &self,
        peer: EndpointId,
        root: Hash,
        limit: u64,
        mut on_progress: impl FnMut(u64),
    ) -> Result<()> {
        let _claim = self.claim(root)?;
        let store = self.receive_store(root).await?;
        let conn = self
            .endpoint
            .connect(peer, iroh_blobs::ALPN)
            .await
            .context("connecting for file transfer")?;
        let mut stream = store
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
                    self.receiving.lock().unwrap().complete.insert(root);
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
    /// The files are moved out of the transfer's own store, which is then
    /// shut down and deleted, whether the files were written, refused or
    /// failed part-way. Fails if nothing was received for `root`.
    pub async fn export(
        &self,
        root: Hash,
        offered: &[Entry],
        dest_dir: &Path,
    ) -> Result<Vec<PathBuf>> {
        let _claim = self.claim(root)?;
        let store = self.receiving.lock().unwrap().stores.get(&root).cloned();
        let store = store.context("nothing was received for this transfer")?;
        let res = write_files(&store, root, offered, dest_dir).await;
        self.discard_receive_store(root, store).await;
        res
    }

    pub async fn shutdown(&self) {
        // Stores of unfinished transfers stay on disk; the next start clears them.
        let open: Vec<FsStore> = {
            let mut receiving = self.receiving.lock().unwrap();
            receiving.order.clear();
            receiving.complete.clear();
            receiving.stores.drain().map(|(_, store)| store).collect()
        };
        for store in open {
            if let Err(e) = store.shutdown().await {
                tracing::debug!("receive store shutdown: {e}");
            }
        }
        if let Err(e) = self.store.shutdown().await {
            tracing::debug!("blob store shutdown: {e}");
        }
    }
}

/// Check the collection in `store` against `offered`, then write its files.
async fn write_files(
    store: &FsStore,
    root: Hash,
    offered: &[Entry],
    dest_dir: &Path,
) -> Result<Vec<PathBuf>> {
    let dest_dir = std::path::absolute(dest_dir)?;
    let collection = Collection::load(root, store.as_ref())
        .await
        .map_err(|e| anyhow::anyhow!("reading file list: {e}"))?;
    check_offered(store, &collection, offered).await?;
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
        store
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
async fn check_offered(store: &FsStore, collection: &Collection, offered: &[Entry]) -> Result<()> {
    const MISMATCH: &str = "the files received are not the ones offered";
    if collection.len() != offered.len() {
        bail!(MISMATCH);
    }
    for ((name, hash), want) in collection.iter().zip(offered) {
        if *name != want.name {
            bail!(MISMATCH);
        }
        match store.blobs().status(*hash).await {
            Ok(BlobStatus::Complete { size }) if size == want.size => {}
            _ => bail!(MISMATCH),
        }
    }
    Ok(())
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

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn leftover_receives_are_kept_by_rank_and_age() {
        let day = Duration::from_secs(24 * 60 * 60);
        // The newest few stay while they are young.
        for rank in 0..MAX_KEPT_RECEIVES {
            assert!(keep_leftover(rank, Duration::ZERO));
            assert!(keep_leftover(rank, 6 * day));
            assert!(!keep_leftover(rank, 7 * day));
            assert!(!keep_leftover(rank, 30 * day));
        }
        // Older ranks go, however young.
        assert!(!keep_leftover(MAX_KEPT_RECEIVES, Duration::ZERO));
        assert!(!keep_leftover(10, day));
    }
}
