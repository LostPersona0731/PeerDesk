//! Only the peer an offer was made to can fetch it; anyone else is refused.

use std::path::PathBuf;

use iroh::{
    Endpoint, RelayMode, address_lookup::MemoryLookup, endpoint::presets, protocol::Router,
};
use peerdesk_transfer::Transfer;

struct Peer {
    transfer: Transfer,
    router: Router,
    _dir: PathBuf,
}

async fn peer(name: &str, lookup: &MemoryLookup) -> Peer {
    let endpoint = Endpoint::builder(presets::Minimal)
        .relay_mode(RelayMode::Disabled)
        .address_lookup(lookup.clone())
        .bind()
        .await
        .unwrap();
    let dir = std::env::temp_dir().join(format!("pd-perm-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let transfer = Transfer::open(endpoint.clone(), &dir, None).await.unwrap();
    let router = Router::builder(endpoint)
        .accept(peerdesk_transfer::ALPN, transfer.protocol())
        .spawn();
    lookup.add_endpoint_info(router.endpoint().addr());
    Peer {
        transfer,
        router,
        _dir: dir,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn only_offered_peer_can_fetch() {
    let lookup = MemoryLookup::new();
    let sender = peer("sender", &lookup).await;
    let friend = peer("friend", &lookup).await;
    let stranger = peer("stranger", &lookup).await;

    let src = sender._dir.join("secret.txt");
    tokio::fs::create_dir_all(&sender._dir).await.unwrap();
    tokio::fs::write(&src, b"gizli veri").await.unwrap();

    let offer = sender
        .transfer
        .prepare(friend.router.endpoint().id(), &[src])
        .await
        .unwrap();
    let sender_id = sender.router.endpoint().id();

    // A peer that was not offered anything is refused.
    let res = stranger
        .transfer
        .download(sender_id, offer.root, u64::MAX, |_| {})
        .await;
    assert!(res.is_err(), "stranger must not be able to fetch");

    // The intended peer gets the file.
    friend
        .transfer
        .download(sender_id, offer.root, u64::MAX, |_| {})
        .await
        .expect("friend download");
    let out = friend._dir.join("out");
    let written = friend
        .transfer
        .export(offer.root, &offer.entries, &out)
        .await
        .unwrap();
    assert_eq!(written.len(), 1);
    assert_eq!(std::fs::read(&written[0]).unwrap(), b"gizli veri");

    // A revoked offer is refused even for the intended peer.
    let src2 = sender._dir.join("other.txt");
    tokio::fs::write(&src2, b"ikinci dosya").await.unwrap();
    let offer2 = sender
        .transfer
        .prepare(friend.router.endpoint().id(), &[src2])
        .await
        .unwrap();
    sender.transfer.revoke(offer2.root);
    let res = friend
        .transfer
        .download(sender_id, offer2.root, u64::MAX, |_| {})
        .await;
    assert!(res.is_err(), "revoked offer must be refused");

    for p in [sender, friend, stranger] {
        p.router.shutdown().await.ok();
        std::fs::remove_dir_all(&p._dir).ok();
    }
}
