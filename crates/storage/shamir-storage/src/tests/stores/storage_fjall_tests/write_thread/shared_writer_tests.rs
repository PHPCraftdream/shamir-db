//! One write thread per database (#2552).

use crate::error::DbError;
use crate::storage_fjall::FjallRepo;
use crate::types::{KvOp, RecordKey, Repo, Store};
use bytes::Bytes;
use futures::StreamExt;
use std::sync::Arc;

fn put(key: &'static [u8]) -> Vec<KvOp> {
    vec![KvOp::Set(
        RecordKey::from_slice(key),
        Bytes::from_static(b"v"),
    )]
}

async fn count(store: &Arc<dyn Store>) -> usize {
    let mut stream = store.iter_stream(64);
    let mut n = 0;
    while let Some(batch) = stream.next().await {
        n += batch.unwrap().len();
    }
    n
}

#[tokio::test]
async fn many_stores_share_one_write_thread() {
    let dir = tempfile::tempdir().unwrap();
    let repo = FjallRepo::new(dir.path()).unwrap();
    let mut stores = Vec::new();
    for i in 0..32 {
        stores.push(repo.store_get(format!("s{i}")).await.unwrap());
    }
    stores[0]
        .set(RecordKey::from_slice(b"set"), Bytes::from_static(b"v"))
        .await
        .unwrap();
    assert_eq!(repo.write_threads_started(), 0, "set starts no thread");
    for store in &stores {
        store.insert(Bytes::from_static(b"v")).await.unwrap();
        store.transact(put(b"k")).await.unwrap();
    }
    assert_eq!(repo.write_threads_started(), 1);
}

#[tokio::test]
async fn dropping_a_store_keeps_the_thread_and_the_other_replies() {
    let dir = tempfile::tempdir().unwrap();
    let repo = FjallRepo::new(dir.path()).unwrap();
    let gone = repo.store_get("gone").await.unwrap();
    let kept = repo.store_get("kept").await.unwrap();
    let release = repo.park_write_thread_for_test().await;

    let mut abandoned = gone.insert(Bytes::from_static(b"v"));
    assert!(futures::poll!(&mut abandoned).is_pending());
    let mut waiting = kept.insert(Bytes::from_static(b"v"));
    assert!(futures::poll!(&mut waiting).is_pending());

    drop(abandoned);
    // Must not join the (parked) thread.
    drop(gone);
    drop(release);

    waiting.await.unwrap();
    kept.insert(Bytes::from_static(b"w")).await.unwrap();
    let gone = repo.store_get("gone").await.unwrap();
    assert_eq!(count(&gone).await, 1, "the queued write still ran");
    assert_eq!(repo.write_threads_started(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn last_handle_ends_the_thread_after_the_queued_writes() {
    let dir = tempfile::tempdir().unwrap();
    let repo = FjallRepo::new(dir.path()).unwrap();
    let probe = repo.release_probe();
    let a = repo.store_get("a").await.unwrap();
    let b = repo.store_get("b").await.unwrap();
    let release = repo.park_write_thread_for_test().await;
    {
        let mut first = a.transact(put(b"one"));
        assert!(futures::poll!(&mut first).is_pending());
        let mut second = b.transact(put(b"two"));
        assert!(futures::poll!(&mut second).is_pending());
    }
    drop(repo);
    drop(a);
    assert!(
        probe.upgrade().is_some(),
        "a store still holds the database"
    );
    drop(release);
    drop(b);
    assert!(
        probe.upgrade().is_none(),
        "the thread's handle is gone too: it was joined"
    );

    let repo = FjallRepo::new(dir.path()).expect("files released");
    for name in ["a", "b"] {
        let store = repo.store_get(name).await.unwrap();
        assert_eq!(count(&store).await, 1);
    }
}

#[tokio::test]
async fn deleting_a_store_with_queued_writes_leaves_the_others_writing() {
    let dir = tempfile::tempdir().unwrap();
    let repo = FjallRepo::new(dir.path()).unwrap();
    let doomed = repo.store_get("doomed").await.unwrap();
    let survivor = repo.store_get("survivor").await.unwrap();
    let release = repo.park_write_thread_for_test().await;

    let mut insert = doomed.insert(Bytes::from_static(b"v"));
    assert!(futures::poll!(&mut insert).is_pending());
    let mut batch = doomed.transact(put(b"doomed"));
    assert!(futures::poll!(&mut batch).is_pending());
    let mut other = survivor.insert(Bytes::from_static(b"v"));
    assert!(futures::poll!(&mut other).is_pending());

    assert!(repo.store_delete("doomed").await.unwrap());
    drop(release);

    assert!(matches!(insert.await, Err(DbError::Storage(_))));
    // fjall's batch commit does not look at the deleted flag: either answer.
    let _ = batch.await;
    other.await.unwrap();
    survivor.transact(put(b"after")).await.unwrap();

    drop(doomed);
    drop(survivor);
    drop(repo);
    let repo = FjallRepo::new(dir.path()).unwrap();
    assert!(!repo
        .stores_list()
        .await
        .unwrap()
        .contains(&"doomed".to_string()));
    let survivor = repo.store_get("survivor").await.unwrap();
    assert_eq!(count(&survivor).await, 2);
}

/// Waiting submitters are admitted in arrival order, so a store with many
/// waiting writes cannot keep another store's write out.
#[tokio::test]
async fn full_queue_admits_in_arrival_order() {
    let order =
        crate::storage_fjall::write_worker_test_seam::admission_order_of_a_full_queue().await;
    assert_eq!(order, [1, 2, 3]);
}
