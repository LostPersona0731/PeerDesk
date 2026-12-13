//! Each received transfer lives in a store of its own, removed after export.

use std::{
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};

use iroh::{
    Endpoint, RelayMode, address_lookup::MemoryLookup, endpoint::presets, protocol::Router,
};
use peerdesk_transfer::{Hash, Prepared, Transfer};

const LEN: usize = 1 << 20;

struct Peer {
    transfer: Transfer,
    router: Router,
    dir: PathBuf,
}

impl Peer {
    /// Where this peer's transfers being received are kept.
    fn recv(&self, root: Hash) -> PathBuf {
        self.dir.join("blobs-recv").join(root.to_hex())
    }
}

async fn peer(name: &str, lookup: &MemoryLookup) -> Peer {
    // Tests run side by side in one process: every peer needs a folder of its own.
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("pd-recv-{}-{n}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    peer_in(dir, lookup).await
}

/// A peer working in `dir`, which may hold what an earlier peer left.
async fn peer_in(dir: PathBuf, lookup: &MemoryLookup) -> Peer {
    let endpoint = Endpoint::builder(presets::Minimal)
        .relay_mode(RelayMode::Disabled)
        .address_lookup(lookup.clone())
        .bind()
        .await
        .unwrap();
    let transfer = Transfer::open(endpoint.clone(), &dir.join("blobs"), None)
        .await
        .unwrap();
    let router = Router::builder(endpoint)
        .accept(peerdesk_transfer::ALPN, transfer.protocol())
        .spawn();
    lookup.add_endpoint_info(router.endpoint().addr());
    Peer {
        transfer,
        router,
        dir,
    }
}

fn content(seed: usize) -> Vec<u8> {
    (0..LEN).map(|i| ((i + seed) * 7 % 251) as u8).collect()
}

/// A sender, a receiver and an offer of one 1 MiB file named `doc.bin`.
async fn setup() -> (Peer, Peer, Prepared, Vec<u8>) {
    let lookup = MemoryLookup::new();
    let sender = peer("sender", &lookup).await;
    let receiver = peer("receiver", &lookup).await;
    let src = sender.dir.join("doc.bin");
    std::fs::create_dir_all(&sender.dir).unwrap();
    let data = content(0);
    std::fs::write(&src, &data).unwrap();
    let offer = sender
        .transfer
        .prepare(receiver.router.endpoint().id(), &[src])
        .await
        .unwrap();
    (sender, receiver, offer, data)
}

async fn receive(
    sender: &Peer,
    receiver: &Peer,
    offer: &Prepared,
    out: &Path,
) -> anyhow::Result<Vec<PathBuf>> {
    let limit = Transfer::download_limit(&offer.entries);
    receiver
        .transfer
        .download(sender.router.endpoint().id(), offer.root, limit, |_| {})
        .await?;
    receiver
        .transfer
        .export(offer.root, &offer.entries, out)
        .await
}

async fn finish<const N: usize>(peers: [Peer; N]) {
    for p in peers {
        p.router.shutdown().await.ok();
        p.transfer.shutdown().await;
        std::fs::remove_dir_all(&p.dir).ok();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn same_content_can_be_received_again_after_the_file_is_deleted() {
    let (sender, receiver, offer, data) = setup().await;
    let out = receiver.dir.join("out");
    let first = receive(&sender, &receiver, &offer, &out).await.unwrap();
    assert_eq!(std::fs::read(&first[0]).unwrap(), data);
    std::fs::remove_file(&first[0]).unwrap();

    let second = receive(&sender, &receiver, &offer, &out).await.unwrap();
    assert_eq!(second, first);
    assert_eq!(std::fs::read(&second[0]).unwrap(), data);
    finish([sender, receiver]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_edited_file_does_not_leak_into_the_next_receive() {
    let (sender, receiver, offer, data) = setup().await;
    let out = receiver.dir.join("out");
    let first = receive(&sender, &receiver, &offer, &out).await.unwrap();
    // Same size, other bytes.
    std::fs::write(&first[0], content(5)).unwrap();

    let second = receive(&sender, &receiver, &offer, &out).await.unwrap();
    assert_ne!(second, first, "the edited file is not overwritten");
    assert_eq!(std::fs::read(&second[0]).unwrap(), data);
    assert_eq!(std::fs::read(&first[0]).unwrap(), content(5));
    finish([sender, receiver]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_receive_folder_is_removed_after_export_and_after_a_refusal() {
    let (sender, receiver, offer, data) = setup().await;
    let out = receiver.dir.join("out");
    let limit = Transfer::download_limit(&offer.entries);
    let sender_id = sender.router.endpoint().id();

    // Written: gone.
    receive(&sender, &receiver, &offer, &out).await.unwrap();
    assert!(!receiver.recv(offer.root).exists());
    // Nothing is left to export.
    let err = receiver
        .transfer
        .export(offer.root, &offer.entries, &out)
        .await
        .expect_err("nothing received");
    assert!(err.to_string().contains("nothing was received"), "{err}");

    // Refused: gone too, and nothing written.
    let mut wrong = offer.entries.clone();
    wrong[0].size -= 1;
    receiver
        .transfer
        .download(sender_id, offer.root, limit, |_| {})
        .await
        .unwrap();
    assert!(receiver.recv(offer.root).exists());
    let before = std::fs::read_dir(&out).unwrap().count();
    let err = receiver
        .transfer
        .export(offer.root, &wrong, &out)
        .await
        .expect_err("refused");
    assert!(err.to_string().contains("not the ones offered"), "{err}");
    assert!(!receiver.recv(offer.root).exists());
    assert_eq!(std::fs::read_dir(&out).unwrap().count(), before);

    // An honest receive of the same content works afterwards.
    let again = receive(&sender, &receiver, &offer, &out).await.unwrap();
    assert_eq!(std::fs::read(&again[0]).unwrap(), data);
    finish([sender, receiver]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stopped_download_keeps_its_data_and_resumes() {
    let (sender, receiver, offer, data) = setup().await;
    let out = receiver.dir.join("out");
    let sender_id = sender.router.endpoint().id();

    let err = receiver
        .transfer
        .download(sender_id, offer.root, LEN as u64 / 2, |_| {})
        .await
        .expect_err("limit below the real size");
    assert!(err.to_string().contains("more data than offered"), "{err}");
    assert!(receiver.recv(offer.root).exists(), "data was removed");
    assert!(receiver.transfer.local_bytes(offer.root).await.unwrap() > 0);

    // Nothing is exported from a download that did not finish.
    let written = receive(&sender, &receiver, &offer, &out).await.unwrap();
    assert_eq!(std::fs::read(&written[0]).unwrap(), data);
    assert!(!receiver.recv(offer.root).exists());
    finish([sender, receiver]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_same_root_is_not_downloaded_twice_at_once() {
    let (sender, receiver, offer, data) = setup().await;
    let out = receiver.dir.join("out");
    let sender_id = sender.router.endpoint().id();
    let limit = Transfer::download_limit(&offer.entries);

    let (a, b) = tokio::join!(
        receiver
            .transfer
            .download(sender_id, offer.root, limit, |_| {}),
        receiver
            .transfer
            .download(sender_id, offer.root, limit, |_| {}),
    );
    let failed: Vec<_> = [a, b].into_iter().filter_map(|r| r.err()).collect();
    assert_eq!(failed.len(), 1, "exactly one must be refused");
    assert!(
        failed[0].to_string().contains("already being received"),
        "{}",
        failed[0]
    );

    // The one that ran finished and can be exported.
    let written = receiver
        .transfer
        .export(offer.root, &offer.entries, &out)
        .await
        .unwrap();
    assert_eq!(std::fs::read(&written[0]).unwrap(), data);
    finish([sender, receiver]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_interrupted_receive_resumes_after_a_restart() {
    let (sender, mut receiver, offer, data) = setup().await;
    let out = receiver.dir.join("out");
    receiver
        .transfer
        .download(
            sender.router.endpoint().id(),
            offer.root,
            LEN as u64 / 2,
            |_| {},
        )
        .await
        .expect_err("stopped");
    let left = receiver.recv(offer.root);
    assert!(left.exists());
    receiver.transfer.shutdown().await;
    assert!(left.exists(), "shutdown keeps unfinished data");

    // A new start on the same folders keeps it, and the same offer finishes.
    let endpoint = receiver.router.endpoint().clone();
    receiver.transfer = Transfer::open(endpoint, &receiver.dir.join("blobs"), None)
        .await
        .unwrap();
    assert!(
        left.exists(),
        "the restart removed a young unfinished receive"
    );
    let written = receive(&sender, &receiver, &offer, &out).await.unwrap();
    assert_eq!(std::fs::read(&written[0]).unwrap(), data);
    assert!(!left.exists());
    finish([sender, receiver]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_oldest_of_four_leftovers_is_gone_after_the_next_open() {
    let lookup = MemoryLookup::new();
    let receiver = peer("receiver", &lookup).await;
    let dir = receiver.dir.clone();
    receiver.router.shutdown().await.ok();
    receiver.transfer.shutdown().await;
    let folders: Vec<PathBuf> = (0..4)
        .map(|i| {
            let folder = dir.join("blobs-recv").join(format!("old{i}"));
            std::fs::create_dir_all(&folder).unwrap();
            // Folder times come from creation: keep them apart.
            std::thread::sleep(std::time::Duration::from_millis(50));
            folder
        })
        .collect();

    let reopened = peer_in(dir, &lookup).await;
    assert!(!folders[0].exists(), "the oldest was kept");
    assert!(folders[1..].iter().all(|f| f.exists()));
    finish([reopened]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_finished_download_is_not_discarded_to_make_room() {
    let lookup = MemoryLookup::new();
    let sender = peer("sender", &lookup).await;
    let receiver = peer("receiver", &lookup).await;
    let sender_id = sender.router.endpoint().id();
    std::fs::create_dir_all(&sender.dir).unwrap();

    let mut offers = Vec::new();
    for seed in 0..5 {
        let src = sender.dir.join(format!("doc{seed}.bin"));
        std::fs::write(&src, content(seed)).unwrap();
        offers.push(
            sender
                .transfer
                .prepare(receiver.router.endpoint().id(), &[src])
                .await
                .unwrap(),
        );
    }
    // The first finishes but is not exported yet; four more are stopped.
    let limit = Transfer::download_limit(&offers[0].entries);
    receiver
        .transfer
        .download(sender_id, offers[0].root, limit, |_| {})
        .await
        .unwrap();
    for offer in &offers[1..] {
        receiver
            .transfer
            .download(sender_id, offer.root, LEN as u64 / 2, |_| {})
            .await
            .expect_err("stopped");
    }
    assert!(receiver.recv(offers[0].root).exists());
    assert!(!receiver.recv(offers[1].root).exists(), "oldest idle kept");
    let out = receiver.dir.join("out");
    let written = receiver
        .transfer
        .export(offers[0].root, &offers[0].entries, &out)
        .await
        .unwrap();
    assert_eq!(std::fs::read(&written[0]).unwrap(), content(0));
    finish([sender, receiver]).await;
}
#[tokio::test(flavor = "multi_thread")]
async fn only_the_newest_unfinished_receives_are_kept() {
    let lookup = MemoryLookup::new();
    let sender = peer("sender", &lookup).await;
    let receiver = peer("receiver", &lookup).await;
    let sender_id = sender.router.endpoint().id();
    std::fs::create_dir_all(&sender.dir).unwrap();

    let mut offers = Vec::new();
    for seed in 0..4 {
        let src = sender.dir.join(format!("doc{seed}.bin"));
        std::fs::write(&src, content(seed)).unwrap();
        let offer = sender
            .transfer
            .prepare(receiver.router.endpoint().id(), &[src])
            .await
            .unwrap();
        // Stopped part-way: the data is kept for resuming.
        receiver
            .transfer
            .download(sender_id, offer.root, LEN as u64 / 2, |_| {})
            .await
            .expect_err("limit below the real size");
        offers.push(offer);
    }
    assert!(!receiver.recv(offers[0].root).exists(), "oldest is kept");
    for offer in &offers[1..] {
        assert!(receiver.recv(offer.root).exists());
    }
    assert_eq!(
        receiver.transfer.local_bytes(offers[0].root).await.unwrap(),
        0
    );

    // The newest still resumes and exports.
    let out = receiver.dir.join("out");
    assert!(receiver.transfer.local_bytes(offers[3].root).await.unwrap() > 0);
    let written = receive(&sender, &receiver, &offers[3], &out).await.unwrap();
    assert_eq!(std::fs::read(&written[0]).unwrap(), content(3));
    finish([sender, receiver]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_offer_store_starts_empty_and_still_works() {
    let lookup = MemoryLookup::new();
    let mut sender = peer("sender", &lookup).await;
    let receiver = peer("receiver", &lookup).await;
    let dir = sender.dir.clone();

    // An earlier run's store, with something extra in it.
    sender.router.shutdown().await.ok();
    sender.transfer.shutdown().await;
    let leftover = dir.join("blobs").join("leftover.bin");
    std::fs::write(&leftover, b"from an earlier run").unwrap();
    sender = peer_in(dir.clone(), &lookup).await;
    assert!(!leftover.exists());
    // A folder that is not one of our stores is left alone.
    let other = dir.join("other");
    std::fs::create_dir_all(&other).unwrap();
    std::fs::write(other.join("keep.txt"), b"x").unwrap();
    sender.router.shutdown().await.ok();
    sender.transfer.shutdown().await;
    let ep = Endpoint::builder(presets::Minimal)
        .relay_mode(RelayMode::Disabled)
        .address_lookup(lookup.clone())
        .bind()
        .await
        .unwrap();
    let plain = Transfer::open(ep, &other, None).await.unwrap();
    assert!(other.join("keep.txt").exists());
    plain.shutdown().await;
    sender = peer_in(dir.clone(), &lookup).await;

    // Offering and receiving work on the fresh store.
    let src = dir.join("doc.bin");
    std::fs::write(&src, content(0)).unwrap();
    let offer = sender
        .transfer
        .prepare(receiver.router.endpoint().id(), &[src])
        .await
        .unwrap();
    let out = receiver.dir.join("out");
    let written = receive(&sender, &receiver, &offer, &out).await.unwrap();
    assert_eq!(std::fs::read(&written[0]).unwrap(), content(0));
    finish([sender, receiver]).await;
}
