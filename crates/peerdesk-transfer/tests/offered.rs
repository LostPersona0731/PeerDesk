//! What arrives is held to what was offered: size while downloading, names
//! and sizes before anything is written.

use std::path::{Path, PathBuf};

use iroh::{
    Endpoint, RelayMode, address_lookup::MemoryLookup, endpoint::presets, protocol::Router,
};
use peerdesk_transfer::{Entry, Transfer};

struct Peer {
    transfer: Transfer,
    router: Router,
    dir: PathBuf,
}

async fn peer(name: &str, lookup: &MemoryLookup) -> Peer {
    let endpoint = Endpoint::builder(presets::Minimal)
        .relay_mode(RelayMode::Disabled)
        .address_lookup(lookup.clone())
        .bind()
        .await
        .unwrap();
    let dir = std::env::temp_dir().join(format!("pd-offered-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let transfer = Transfer::open(endpoint.clone(), &dir, None).await.unwrap();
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

async fn finish(peers: [Peer; 2]) {
    for p in peers {
        p.router.shutdown().await.ok();
        std::fs::remove_dir_all(&p.dir).ok();
    }
}

fn is_empty(dir: &Path) -> bool {
    std::fs::read_dir(dir).unwrap().next().is_none()
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_offered_files_are_written() {
    let lookup = MemoryLookup::new();
    let sender = peer("sender", &lookup).await;
    let receiver = peer("receiver", &lookup).await;
    let sender_id = sender.router.endpoint().id();

    let a = sender.dir.join("a.txt");
    let b = sender.dir.join("b.bin");
    std::fs::create_dir_all(&sender.dir).unwrap();
    std::fs::write(&a, b"first file").unwrap();
    std::fs::write(&b, vec![7u8; 200_000]).unwrap();
    let offer = sender
        .transfer
        .prepare(receiver.router.endpoint().id(), &[a, b])
        .await
        .unwrap();
    assert_eq!(offer.entries.len(), 2);

    // A download below the real size is stopped.
    let res = receiver
        .transfer
        .download(sender_id, offer.root, 100, |_| {})
        .await;
    let err = res.expect_err("limit below the real size").to_string();
    assert!(err.contains("more data than offered"), "{err}");

    // The limit worked out from the offer is enough for the whole transfer.
    let limit = Transfer::download_limit(&offer.entries);
    let out = receiver.dir.join("out");
    std::fs::create_dir_all(&out).unwrap();

    let mut wrong_name = offer.entries.clone();
    wrong_name[0].name = "other.txt".into();
    let mut wrong_size = offer.entries.clone();
    wrong_size[1].size -= 1;
    let mut missing = offer.entries.clone();
    missing.pop();
    let mut extra = offer.entries.clone();
    extra.push(Entry {
        name: "c.txt".into(),
        size: 1,
    });
    let mut swapped = offer.entries.clone();
    swapped.reverse();
    // A refused export ends the receive, so each case downloads again.
    for (what, expected) in [
        ("wrong name", wrong_name),
        ("wrong size", wrong_size),
        ("missing entry", missing),
        ("extra entry", extra),
        ("other order", swapped),
    ] {
        receiver
            .transfer
            .download(sender_id, offer.root, limit, |_| {})
            .await
            .expect("download within the limit");
        let res = receiver.transfer.export(offer.root, &expected, &out).await;
        let err = res.expect_err(what).to_string();
        assert!(err.contains("not the ones offered"), "{what}: {err}");
        assert!(is_empty(&out), "{what}: something was written");
    }

    receiver
        .transfer
        .download(sender_id, offer.root, limit, |_| {})
        .await
        .expect("download within the limit");
    // What was offered is written.
    let written = receiver
        .transfer
        .export(offer.root, &offer.entries, &out)
        .await
        .unwrap();
    assert_eq!(written.len(), 2);
    assert_eq!(std::fs::read(out.join("a.txt")).unwrap(), b"first file");
    assert_eq!(std::fs::read(out.join("b.bin")).unwrap().len(), 200_000);

    finish([sender, receiver]).await;
}
