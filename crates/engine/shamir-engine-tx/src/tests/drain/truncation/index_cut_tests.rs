//! Index entries, vector chunks and journal events reach the store before the
//! commit's WAL frame: what a power cut keeps of them must be taken back.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serial_test::serial;
use shamir_query_types::admin::CreateIndexOp;
use shamir_query_types::read::{FieldId, IdPath};
use shamir_tx::changefeed::cold::events_in_range;
use shamir_tx::IsolationLevel;
use shamir_types::codecs::interned::codec::query_value_to_inner;
use shamir_types::core::interner::InternerKey;
use shamir_types::types::common::{new_map, new_map_wc};
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::{InnerValue, QueryValue};
use shamir_wal::WalSink;

use super::truncation_tests::reopen_disk_repo;
use crate::index2::backend::{IndexQuery, IndexResult};
use crate::meta::recovery_marker::save_last_committed;
use crate::repo::{BoxRepoFactory, RepoInstance};
use crate::table::table_manager::TableManager;
use crate::table::TableConfig;

struct Fixture {
    dir: tempfile::TempDir,
    repo: RepoInstance,
}

/// What a cut will leave: the marker and the WAL length of this moment.
struct Stall {
    kept: u64,
    segment: PathBuf,
    synced_len: u64,
}

async fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let repo = RepoInstance::from_factory(
        "cut".into(),
        BoxRepoFactory::fjall_raw(dir.path().join("cut")),
        vec![TableConfig::new("t")],
    )
    .await
    .unwrap();
    repo.disable_background_drainer_for_test();
    Fixture { dir, repo }
}

/// Drain what is committed; from here on no WAL fsync completes.
async fn stall(repo: &RepoInstance, dir: &Path) -> Stall {
    repo.repo_interner().await.unwrap().persist().await.unwrap();
    repo.drainer().drain_all(&repo.core).await.unwrap();
    let kept = repo.tx_gate().await.unwrap().last_committed();
    let segment = dir.join("cut.shamirwal").join("00000000.wal");
    let synced_len = std::fs::metadata(&segment).unwrap().len();
    WalSink::arm_pause_next_file_sync();
    Stall {
        kept,
        segment,
        synced_len,
    }
}

/// The store keeps what it has, the marker is the older one, the unsynced WAL
/// tail is gone.
async fn power_cut(repo: RepoInstance, dir: &Path, stall: Stall) -> RepoInstance {
    WalSink::wait_file_sync_paused().await;
    let info = repo.tx_info_store().await.unwrap();
    save_last_committed(&info, stall.kept).await.unwrap();
    drop((info, repo));
    std::fs::OpenOptions::new()
        .write(true)
        .open(&stall.segment)
        .unwrap()
        .set_len(stall.synced_len)
        .unwrap();
    reopen_disk_repo("cut", dir.join("cut"), vec![TableConfig::new("t")]).await
}

async fn email(table: &TableManager, value: &str) -> InnerValue {
    let interner = table.interner().get().await.unwrap();
    let mut map = new_map();
    map.insert("email".to_string(), QueryValue::Str(value.to_string()));
    query_value_to_inner(&QueryValue::Map(map), interner).unwrap()
}

/// Whether the insert of `value` is accepted.
async fn insert(repo: &RepoInstance, value: &InnerValue) -> Option<RecordId> {
    let table = repo.get_table("t").await.unwrap();
    let (mut tx, _guard) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
    let rid = table.insert_tx(value, Some(&mut tx)).await.ok()?;
    repo.commit_tx(tx).await.ok()?;
    Some(rid)
}

async fn delete(repo: &RepoInstance, rid: RecordId) {
    let table = repo.get_table("t").await.unwrap();
    let (mut tx, _guard) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
    assert!(table.delete_tx(rid, Some(&mut tx)).await.unwrap());
    repo.commit_tx(tx).await.unwrap();
}

async fn owner(table: &TableManager, value: &str) -> Option<RecordId> {
    let interner = table.interner().get().await.unwrap();
    let index = interner.touch_ind("by_email").unwrap().key().id();
    table
        .index_manager()
        .lookup_by_unique_index(index, &[InnerValue::Str(value.into())])
        .await
        .unwrap()
}

async fn unique_fixture() -> Fixture {
    let fixture = fixture().await;
    let table = fixture.repo.get_table("t").await.unwrap();
    table
        .create_unique_index("by_email", &["email"])
        .await
        .unwrap();
    fixture
}

#[tokio::test]
#[serial]
async fn lost_unique_insert_can_be_made_again() {
    let Fixture { dir, repo } = unique_fixture().await;
    let table = repo.get_table("t").await.unwrap();
    let value = email(&table, "b@x").await;
    drop(table);

    let stalled = stall(&repo, dir.path()).await;
    let lost = insert(&repo, &value).await.unwrap();
    let repo = power_cut(repo, dir.path(), stalled).await;

    let table = repo.get_table("t").await.unwrap();
    assert!(table.get(lost).await.is_err(), "the commit is lost");
    assert_eq!(owner(&table, "b@x").await, None);
    let again = email(&table, "b@x").await;
    assert!(insert(&repo, &again).await.is_some(), "value still taken");
}

#[tokio::test]
#[serial]
async fn lost_delete_keeps_the_value_taken() {
    let Fixture { dir, repo } = unique_fixture().await;
    let table = repo.get_table("t").await.unwrap();
    let value = email(&table, "a@x").await;
    drop(table);
    let rid = insert(&repo, &value).await.unwrap();

    let stalled = stall(&repo, dir.path()).await;
    delete(&repo, rid).await;
    let repo = power_cut(repo, dir.path(), stalled).await;

    let table = repo.get_table("t").await.unwrap();
    assert!(table.get(rid).await.is_ok(), "the delete is lost");
    assert_eq!(owner(&table, "a@x").await, Some(rid));
    let again = email(&table, "a@x").await;
    assert!(insert(&repo, &again).await.is_none(), "two rows, one value");
}

#[tokio::test]
#[serial]
async fn lost_event_is_not_kept_in_the_journal() {
    let Fixture { dir, repo } = fixture().await;
    insert(&repo, &InnerValue::Str("a".into())).await.unwrap();

    let stalled = stall(&repo, dir.path()).await;
    let kept = stalled.kept;
    insert(&repo, &InnerValue::Str("b".into())).await.unwrap();
    let store = repo.core.follower_journal_store().await.unwrap();
    // The journal writer is a task of its own.
    while events_in_range(store.as_ref(), kept, u64::MAX, 16)
        .await
        .unwrap()
        .is_empty()
    {
        tokio::task::yield_now().await;
    }
    drop(store);
    let repo = power_cut(repo, dir.path(), stalled).await;

    let visible = repo.tx_gate().await.unwrap().last_committed();
    let store = repo.core.follower_journal_store().await.unwrap();
    let above = events_in_range(store.as_ref(), visible, u64::MAX, 16)
        .await
        .unwrap();
    assert!(above.is_empty(), "served above {visible}: {above:?}");
}

async fn vector_index(table: &TableManager, field: u64) {
    let path = IdPath::new(vec![FieldId::new(field).expect("field id")]).expect("path");
    let op = CreateIndexOp {
        create_index: "vec_idx".into(),
        table: "t".into(),
        fields: vec![path],
        unique: false,
        sorted: false,
        repo: "main".into(),
        index_type: Some("vector".into()),
        fts_tokenizer: None,
        fts_language: None,
        functional_op: None,
        functional_args: None,
        vector_dim: Some(3),
        vector_metric: Some("cosine".into()),
        vector_quantization: None,
        include: Vec::new(),
        if_not_exists: false,
    };
    table.create_index_v2(&op).await.unwrap();
}

#[tokio::test]
#[serial]
async fn lost_delete_keeps_the_vector() {
    let Fixture { dir, repo } = fixture().await;
    let table = repo.get_table("t").await.unwrap();
    let interner = table.interner().get().await.unwrap();
    let field = interner.touch_ind("embedding").unwrap().key().id();
    vector_index(&table, field).await;
    drop(table);
    let mut map = new_map_wc(1);
    let vector = [1.0, 0.0, 0.0].map(InnerValue::F64).to_vec();
    map.insert(InternerKey::new(field), InnerValue::List(vector));
    let rid = insert(&repo, &InnerValue::Map(map)).await.unwrap();

    let stalled = stall(&repo, dir.path()).await;
    delete(&repo, rid).await;
    let repo = power_cut(repo, dir.path(), stalled).await;

    let table = repo.get_table("t").await.unwrap();
    assert!(table.get(rid).await.is_ok(), "the delete is lost");
    let backends = table.index2_registry().all_backends().await;
    let backend = Arc::clone(backends.first().expect("vector backend"));
    let found = backend
        .lookup(IndexQuery::Vector {
            vec: vec![1.0, 0.0, 0.0],
            k: 10,
            opts: crate::index2::vector::SearchOpts::default(),
        })
        .await
        .unwrap();
    let IndexResult::Ranked(hits) = found else {
        panic!("vector lookup returns ranked hits");
    };
    assert!(hits.iter().any(|(hit, _)| *hit == rid), "vector gone");
}
