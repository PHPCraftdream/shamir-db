//! A disk repository keeps nothing acknowledged only in memory: what its
//! backing store does not hold, a killed process loses.

#![cfg(feature = "fjall")]

use std::path::Path;
use std::sync::Arc;

use bytes::Bytes;
use futures::StreamExt;
use shamir_engine_table::test_support::schema_test_helpers::query_value_to_inner_tracked;
use shamir_storage::types::{AtomicCommitOutcome, RecordKey, Repo, Store};
use shamir_types::types::common::new_map;
use shamir_types::types::value::QueryValue;

use crate::repo::{BoxRepoFactory, RepoFactory, RepoInstance};
use crate::table::{TableConfig, TableManager};

/// Far more than a write-back buffer drains while the calls below run.
const ROWS: usize = 6_000;

async fn indexed_table(dir: &Path) -> (RepoInstance, TableManager) {
    let repo = RepoInstance::from_factory(
        "main".into(),
        BoxRepoFactory::fjall(dir),
        vec![TableConfig::new("items")],
    )
    .await
    .unwrap();
    let table = repo.get_table("items").await.unwrap();
    let interner = table.interner().get().await.unwrap();
    let mut rows = Vec::with_capacity(ROWS);
    for i in 0..ROWS {
        let mut map = new_map();
        map.insert("v".to_string(), QueryValue::Int(i as i64));
        let (row, new_keys) =
            query_value_to_inner_tracked(&QueryValue::Map(map), interner).unwrap();
        if !new_keys.is_empty() {
            table.interner().save_new_keys(&new_keys).await.unwrap();
        }
        rows.push(row);
    }
    table.insert_many(&rows).await.unwrap();
    table.create_index("by_v", &["v"]).await.unwrap();
    (repo, table)
}

/// Keys the backing store of the table's info store holds right now.
async fn keys_in_backing(table: &TableManager) -> usize {
    let backing: Arc<dyn Store> = table
        .info_store()
        .raw_backend()
        .await
        .expect("a cached info store");
    let mut stream = backing.iter_stream(1_000);
    let mut count = 0;
    while let Some(page) = stream.next().await {
        count += page.unwrap().len();
    }
    count
}

#[tokio::test]
async fn an_index_is_in_the_backing_store_when_its_creation_returns() {
    let dir = tempfile::tempdir().unwrap();
    let (_repo, table) = indexed_table(dir.path()).await;

    let held = keys_in_backing(&table).await;
    assert!(held >= ROWS, "only {held} keys reached the backing store");
}

#[tokio::test]
async fn a_rename_right_after_an_index_keeps_its_postings() {
    let dir = tempfile::tempdir().unwrap();
    let (repo, _table) = indexed_table(dir.path()).await;

    assert!(repo.rename_table_stores("items", "renamed").await.unwrap());

    let renamed = repo.get_table("renamed").await.unwrap();
    let held = keys_in_backing(&renamed).await;
    assert!(held >= ROWS, "only {held} keys survived the rename");
}

#[tokio::test]
async fn an_atomic_batch_reaches_the_cached_reads() {
    let dir = tempfile::tempdir().unwrap();
    let repo = BoxRepoFactory::fjall(dir.path()).create().await.unwrap();
    let store = repo.store_get("__info__items").await.unwrap();
    let key = RecordKey::from_slice(b"probe");
    store
        .set(key.clone(), Bytes::from_static(b"old"))
        .await
        .unwrap();
    assert_eq!(
        store.get(key.clone()).await.unwrap(),
        Bytes::from_static(b"old")
    );

    repo.validate_repo_wide_atomic_batch("app/main").unwrap();
    let mut batch = repo.begin_atomic_batch().await.unwrap();
    batch
        .set("__info__items", key.clone(), Bytes::from_static(b"new"))
        .unwrap();
    assert!(matches!(
        batch.commit().await.unwrap(),
        AtomicCommitOutcome::Committed
    ));

    assert_eq!(store.get(key).await.unwrap(), Bytes::from_static(b"new"));
}

#[test]
fn a_cloned_raw_factory_stays_raw() {
    let raw = BoxRepoFactory::fjall_raw("unused");
    assert!(matches!(raw.clone(), BoxRepoFactory::Fjall(_)));
}
