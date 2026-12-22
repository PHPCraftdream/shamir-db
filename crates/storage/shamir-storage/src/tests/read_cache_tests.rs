//! `ReadCacheStore`: reads are cached, writes are never delayed.

use std::sync::Arc;

use bytes::Bytes;

use crate::storage_in_memory::InMemoryStore;
use crate::storage_membuffer::{MemBufferConfig, ReadCacheStore};
use crate::types::{KvOp, RecordKey, Store};

fn views() -> (Arc<dyn Store>, ReadCacheStore) {
    let backing: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let view = ReadCacheStore::new(Arc::clone(&backing), MemBufferConfig::default());
    (backing, view)
}

fn key(i: usize) -> RecordKey {
    RecordKey::from_slice(format!("key-{i}").as_bytes())
}

#[tokio::test]
async fn every_write_is_in_the_backing_store_when_it_returns() {
    let (backing, view) = views();
    let items: Vec<_> = (0..1_000)
        .map(|i| (key(i), Bytes::from_static(b"v")))
        .collect();
    view.set_many(items).await.unwrap();
    view.set(key(1_000), Bytes::from_static(b"v"))
        .await
        .unwrap();

    let keys: Vec<_> = (0..=1_000).map(key).collect();
    let held = backing.get_many(keys).await.unwrap();
    assert!(held.iter().all(Option::is_some));
}

#[tokio::test]
async fn a_cached_value_is_not_served_after_a_write_through_the_view() {
    let (_backing, view) = views();
    view.set(key(1), Bytes::from_static(b"old")).await.unwrap();
    assert_eq!(view.get(key(1)).await.unwrap(), Bytes::from_static(b"old"));

    view.transact(vec![KvOp::Set(key(1), Bytes::from_static(b"new"))])
        .await
        .unwrap();
    assert_eq!(view.get(key(1)).await.unwrap(), Bytes::from_static(b"new"));

    view.remove(key(1)).await.unwrap();
    assert!(view.get(key(1)).await.is_err());

    // The cached "absent" answer goes too.
    view.set(key(1), Bytes::from_static(b"again"))
        .await
        .unwrap();
    assert_eq!(
        view.get(key(1)).await.unwrap(),
        Bytes::from_static(b"again")
    );
}
