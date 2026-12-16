use crate::db_instance::db_instance::DbInstance;
use crate::repo::{RepoConfig, RepoInstance};
use crate::table::interner_manager::InternerManager;
use crate::table::tests::write::record_mutation::execution::shared::write_exec_tests::*;
use crate::table::tests::write::support::touch_id;
use crate::table::{TableConfig, TableManager};
use futures::StreamExt;
use shamir_engine_repo::repo_types::BoxRepoFactory;
use shamir_query_builder::write::field_dictionary::{FieldResolver, LocalFieldDictionary};
use shamir_query_builder::write::{self, doc};
use shamir_query_types::read::FieldId;
use shamir_storage::types::Repo;
use shamir_types::core::interner::{InternerQuota, TouchInd};
use shamir_types::types::common::new_map;
use std::rc::Rc;

/// Touch `names` on `tbl`'s LIVE interner strictly in memory — no persist,
/// no `dict_scope` — and snapshot the returned ids into an owned builder
/// scope. Returns the scope plus each name's assigned id so the restart
/// assertion can check the exact mapping that survived, not just presence.
async fn touch_scope_memory_only(
    tbl: &TableManager,
    names: &[&str],
) -> (Rc<dyn FieldResolver>, Vec<(String, u64)>) {
    let interner = tbl.interner().get().await.unwrap();
    let mut dict = LocalFieldDictionary::new();
    let mut ids = Vec::with_capacity(names.len());
    for name in names {
        let id = match interner.touch_ind(name).expect("live interner touch") {
            TouchInd::Exists(k) | TouchInd::New(k) => k.id(),
        };
        dict.touch(name, FieldId::new(id).expect("nonzero fixture field id"))
            .expect("fixture dictionary touch");
        ids.push((name.to_string(), id));
    }
    (Rc::new(dict), ids)
}

/// Build a FRESH `InternerManager` over the repo's backing `__interner__`
/// store — a restart simulation. First runs the graceful-shutdown flush
/// (`flush_buffers`), because the auto interner checkpoint only fires every
/// `INTERNER_CHECKPOINT_INTERVAL` commits fire-and-forget; shutdown is the
/// deterministic durability point for the repo interner. The fresh manager
/// shares no in-memory state with the live manager; its lazy `get()` loads
/// only what was durably persisted.
async fn reloaded_interner(repo: &RepoInstance) -> InternerManager {
    repo.flush_buffers().await.expect("graceful-shutdown flush");
    let store = repo
        .seed_backing_repo()
        .store_get("__interner__")
        .await
        .expect("backing __interner__ store");
    InternerManager::new(store)
}

/// This test verifies that new interned keys are persisted after insert.
/// Without auto-persist, a "restart" (new InternerManager on same storage)
/// would lose the keys and fail to read back the data correctly.
#[tokio::test]
async fn test_interner_persisted_after_insert() {
    // Setup: create table via raw storage (so we can simulate restart)
    let repo_config = RepoConfig {
        name: "default".to_string(),
        factory: BoxRepoFactory::in_memory(),
        tables: vec![TableConfig::new("users")],
    };
    let db = DbInstance::with_repos(vec![repo_config]).await.unwrap();
    let table = db.get_table("default", "users").await.unwrap();
    let repo = db.get_repo("default").unwrap();

    // Insert records with new field keys ("brand_new_field" never seen
    // before). The names are touched in memory only — nothing is persisted
    // before the DML runs.
    let (scope, ids) = touch_scope_memory_only(&table, &["brand_new_field"]).await;
    let op = write::insert("users")
        .row(doc().set("brand_new_field", "value1").unwrap())
        .row(doc().set("brand_new_field", "value2").unwrap())
        .build(scope.as_ref())
        .unwrap();
    insert_via_tx(&repo, &table, &op, true).await.unwrap();

    // Restart proof: a FRESH interner over the same backing store must know
    // the mapping. Pre-persist this would be empty; the committed insert's
    // interner delta must have been written durably.
    let reloaded = reloaded_interner(&repo).await;
    let fresh = reloaded.get().await.unwrap();
    let expected_id = ids
        .iter()
        .find(|(name, _)| name == "brand_new_field")
        .map(|(_, id)| *id)
        .unwrap();
    let key = fresh
        .get_ind("brand_new_field")
        .expect("brand_new_field must survive a restart after insert");
    assert_eq!(
        key.id(),
        expected_id,
        "restarted interner must resolve brand_new_field to the original id"
    );
}

/// Same test for execute_update: new set fields should be persisted.
#[tokio::test]
async fn test_interner_persisted_after_update() {
    let (table, repo) = setup_table_with_users().await;
    let refs = new_map();

    // Update with a brand new field key, touched in memory only — the
    // seeded users ("name"/"age"/"status") never interned it, and nothing
    // is persisted before the DML.
    let (scope, ids) = touch_scope_memory_only(&table, &["completely_new_key"]).await;
    let op = write::update("users")
        .scoped(scope)
        .set(doc().set("completely_new_key", 42_i64).unwrap())
        .build()
        .unwrap();
    update_via_tx(&repo, &table, &op, &refs).await.unwrap();

    // Restart proof: the fresh interner over the backing store must know it.
    let reloaded = reloaded_interner(&repo).await;
    let fresh = reloaded.get().await.unwrap();
    let expected_id = ids
        .iter()
        .find(|(name, _)| name == "completely_new_key")
        .map(|(_, id)| *id)
        .unwrap();
    let key = fresh
        .get_ind("completely_new_key")
        .expect("completely_new_key must survive a restart after update");
    assert_eq!(
        key.id(),
        expected_id,
        "restarted interner must resolve completely_new_key to the original id"
    );
}

/// Same test for execute_set: upsert should persist new keys.
#[tokio::test]
async fn test_interner_persisted_after_set() {
    let (table, repo) = setup_empty_table().await;

    let (scope, ids) =
        touch_scope_memory_only(&table, &["unique_field_xyz", "another_new_field"]).await;
    let op = write::upsert("users")
        .scoped(scope)
        .key(doc().set("unique_field_xyz", "val").unwrap())
        .value(
            doc()
                .set("unique_field_xyz", "val")
                .unwrap()
                .set("another_new_field", 99_i64)
                .unwrap(),
        )
        .build()
        .unwrap();
    set_via_tx(&repo, &table, &op).await.unwrap();

    // Restart proof: BOTH names must be readable from a fresh interner
    // loaded off the backing store, at their original ids.
    let reloaded = reloaded_interner(&repo).await;
    let fresh = reloaded.get().await.unwrap();
    for (name, expected_id) in &ids {
        let key = fresh
            .get_ind(name)
            .unwrap_or_else(|| panic!("{name} must survive a restart after set"));
        assert_eq!(key.id(), *expected_id, "{name} must keep its original id");
    }
}

/// RU8 acceptance 6: an interner-quota rejection must leave NO visible row
/// and NO WAL record. The quota manager is installed on an empty repo before
/// creating the table; the pre-touched name exhausts the cap, so the
/// dictionary touch the write pipeline needs for its next field is the one
/// that gets rejected.
#[tokio::test]
async fn rv_types_2eb39dfd_insert_quota_failure_no_row_no_wal() {
    // The constructor installs the quota manager before recovery, then this
    // admitted publication registers the fully initialized repo in the DB.
    let db = DbInstance::new();
    let instance = crate::repo::RepoInstance::from_factory_with_interner_quota_for_test(
        "default".to_string(),
        BoxRepoFactory::in_memory(),
        Vec::new(),
        InternerQuota {
            max_names: 1,
            max_bytes: 1_048_576,
        },
    )
    .await
    .unwrap();
    let permit = instance.write_domain().admit().await.unwrap();
    db.publish_repo_admitted(instance, &permit).unwrap();
    drop(permit);
    let repo = db.get_repo("default").unwrap();
    db.create_table_checked("default", "users").await.unwrap();
    let table = db.get_table("default", "users").await.unwrap();
    // Exhaust the cap before the insert runs.
    table
        .interner()
        .get()
        .await
        .unwrap()
        .touch_ind("occupied")
        .unwrap();

    let wal = repo.repo_wal().await.unwrap();
    let wal_len_before = wal.recover().await.unwrap().len();

    // Lowering the insert's row through the dictionary requires interning
    // `fresh_field`; the exhausted cap must refuse that touch before any op
    // is produced.
    let err = touch_id(&table, "fresh_field")
        .await
        .expect_err("intern over the interner quota must fail");
    assert!(
        matches!(
            err,
            shamir_types::core::interner::InternerError::QuotaExceeded { .. }
        ),
        "unexpected error: {err:?}"
    );

    // No WAL record for the failed implicit insert.
    assert_eq!(
        wal.recover().await.unwrap().len(),
        wal_len_before,
        "a quota-rejected implicit insert must append no WAL record"
    );

    // No visible row: the rejected touch consumed nothing.
    let stream = table.list_stream(64);
    futures::pin_mut!(stream);
    let mut count = 0usize;
    while let Some(batch) = stream.next().await {
        count += batch.unwrap().len();
    }
    assert_eq!(count, 0, "quota-rejected insert must leave no row");
}
