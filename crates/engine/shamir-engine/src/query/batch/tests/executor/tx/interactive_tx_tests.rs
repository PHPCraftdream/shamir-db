//! Interactive (multi-call) transaction tests.

use futures::StreamExt;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::dict::{DictError, FieldResolver};
use shamir_query_builder::query::Query;
use shamir_query_builder::write;
use shamir_query_builder::write::doc;
use shamir_query_types::filter::Filter;
use shamir_query_types::read::{
    FieldId, FieldTarget, IdPath, OpSlot, QueryRecord,
};
use shamir_storage::storage_in_memory::InMemoryRepo;
use shamir_types::access::Actor;
use shamir_types::core::interner::{InternerKey, TouchInd};
use shamir_types::record_view::RecordView;
use std::sync::Arc;

use crate::query::batch::{
    BatchError, commit_interactive_tx, execute_batch_unchecked as execute_batch,
    execute_in_open_tx_unchecked as execute_in_open_tx, open_interactive_tx,
};

use super::super::common::TxTestResolver;

/// `FieldTarget::Source(IdPath([id(field)]))` for a spelling registered in
/// the fixture scope — the numeric replacement for the legacy textual
/// `field: vec!["...".to_string()]` literals.
fn target(scope: &dyn FieldResolver, field: &str) -> FieldTarget {
    let id = scope
        .field(field)
        .expect("spelling registered in fixture scope");
    FieldTarget::Source(IdPath::new(vec![id]).expect("single-segment path"))
}

// `Batch::build` negotiates `ResultEncoding::Id`, so SIMPLE field projections
// (`SELECT name,qty`, with or without `where_`/`order_by`) come back as
// `QueryRecord::IdBytes` — opaque id-keyed msgpack. The name-keyed getters on
// `QueryRecord::Direct` would return `None` on every such row. Decode through
// the real [`RecordView`] and look fields up by their actual [`FieldId`] from
// the same interner-backed [`InternerScope`] that built the request.
// Aggregate / GROUP BY / computed selects fall back to the Name path
// (`is_select_simple` returns false in read/execution/dispatch.rs), so those
// rows stay `QueryRecord::Direct` and keep the name-keyed getters.
fn id_view(record: &QueryRecord) -> RecordView<'_> {
    match record {
        QueryRecord::IdBytes(bytes) => {
            RecordView::new(bytes).expect("IdBytes row must be valid id-keyed msgpack")
        }
        other => panic!(
            "ResultEncoding::Id rows must be QueryRecord::IdBytes, got {other:?}"
        ),
    }
}

fn id_row_str(record: &QueryRecord, scope: &InternerScope, field: &str) -> Option<String> {
    let id = scope
        .field(field)
        .expect("spelling registered in fixture scope")
        .get();
    id_view(record).get_str(InternerKey::new(id)).map(str::to_owned)
}

fn id_row_i64(record: &QueryRecord, scope: &InternerScope, field: &str) -> Option<i64> {
    let id = scope
        .field(field)
        .expect("spelling registered in fixture scope")
        .get();
    id_view(record).get_int(InternerKey::new(id))
}

/// Field dictionary bound to the REAL interner ids of the underlying table:
/// every requested spelling is interned via `touch_ind` before the fixture
/// is built, so the scoped builder lowers to exactly the `InternerKey` ids
/// the stored rows carry.
struct InternerScope {
    fields: Vec<(String, FieldId)>,
}

impl InternerScope {
    async fn from_table(table: &crate::table::TableManager, spellings: &[&str]) -> Self {
        let interner = table.interner().get().await.unwrap();
        let mut fields = Vec::new();
        for spelling in spellings {
            let id = match interner.touch_ind(spelling).unwrap() {
                TouchInd::Exists(key) | TouchInd::New(key) => key.id(),
            };
            fields.push((
                spelling.to_string(),
                FieldId::new(id).expect("interner ids are nonzero"),
            ));
        }
        table.interner().persist().await.unwrap();
        Self { fields }
    }
}

impl FieldResolver for InternerScope {
    fn field(&self, name: &str) -> Result<FieldId, DictError> {
        self.fields
            .iter()
            .find(|(spelling, _)| spelling == name)
            .map(|(_, id)| *id)
            .ok_or_else(|| DictError::UnknownField(name.to_owned()))
    }
}

// ============================================================================
// Phase B — interactive (multi-call) transaction glue
// ============================================================================

#[tokio::test]
async fn interactive_tx_read_resolves_overlay_interned_field_names() {
    let repo = crate::repo::RepoInstance::from_factory(
        "test".into(),
        crate::repo::repo_types::BoxRepoFactory::in_memory(),
        vec![crate::table::TableConfig::new("users")],
    )
    .await
    .unwrap();
    let resolver = TxTestResolver { repo: repo.clone() };
    let users = repo.get_table("users").await.unwrap();
    let scope = std::rc::Rc::new(
        InternerScope::from_table(&users, &["name", "qty", "overlay_group"]).await,
    );
    let (mut tx, guard) = open_interactive_tx(&repo.core, shamir_tx::IsolationLevel::Snapshot)
        .await
        .unwrap();

    let mut insert_batch = Batch::new();
    insert_batch
        .try_insert(
            "insert-1",
            write::insert("users").row(
                doc()
                    .set("name", "overlay-name-12")
                    .unwrap()
                    .set("qty", 12)
                    .unwrap()
                    .set("overlay_group", "shared")
                    .unwrap(),
            ),
            scope.as_ref(),
        )
        .unwrap();
    insert_batch
        .try_insert(
            "insert-2",
            write::insert("users").row(
                doc()
                    .set("name", "overlay-name-37")
                    .unwrap()
                    .set("qty", 37)
                    .unwrap()
                    .set("overlay_group", "other")
                    .unwrap(),
            ),
            scope.as_ref(),
        )
        .unwrap();
    insert_batch
        .try_insert(
            "insert-3",
            write::insert("users").row(
                doc()
                    .set("name", "overlay-name-25")
                    .unwrap()
                    .set("qty", 7)
                    .unwrap()
                    .set("overlay_group", "shared")
                    .unwrap(),
            ),
            scope.as_ref(),
        )
        .unwrap();
    execute_in_open_tx(
        &insert_batch.build(),
        &resolver,
        None,
        None,
        &Actor::System,
        "test",
        &mut tx,
    )
    .await
    .unwrap();

    let mut read_batch = Batch::new();
    let plain = read_batch
        .try_query(
            "plain",
            Query::from("users")
                .with_scope(scope.clone())
                .select(["name", "qty"]),
        )
        .unwrap();
    let response = execute_in_open_tx(
        &read_batch.build(),
        &resolver,
        None,
        None,
        &Actor::System,
        "test",
        &mut tx,
    )
    .await
    .unwrap();
    let plain = &response.results[&OpSlot(plain.slot())].records;
    assert_eq!(plain.len(), 3);
    let mut plain_rows = plain
        .iter()
        .map(|record| {
            (
                id_row_str(record, scope.as_ref(), "name").unwrap_or_default(),
                id_row_i64(record, scope.as_ref(), "qty").unwrap_or_default(),
            )
        })
        .collect::<Vec<_>>();
    plain_rows.sort_unstable();
    assert_eq!(
        plain_rows,
        vec![
            ("overlay-name-12".to_string(), 12),
            ("overlay-name-25".to_string(), 7),
            ("overlay-name-37".to_string(), 37),
        ]
    );

    let mut ordered = Batch::new();
    let ordered_h = ordered
        .try_query(
            "ordered",
            Query::from("users")
                .with_scope(scope.clone())
                .select(["name", "qty"])
                .order_by_asc("qty"),
        )
        .unwrap();
    let descending_h = ordered
        .try_query(
            "descending",
            Query::from("users")
                .with_scope(scope.clone())
                .select(["name", "qty"])
                .order_by_desc("qty"),
        )
        .unwrap();
    let conditional_false = shamir_query_builder::val::cond(
        shamir_query_builder::filter::eq(scope.as_ref(), "qty", 7).unwrap(),
        shamir_query_builder::val::lit(1),
        shamir_query_builder::val::lit(0),
    );
    let condition_false_h = ordered
        .try_query(
            "condition_false",
            Query::from("users")
                .with_scope(scope.clone())
                .select(["name", "qty"])
                .where_(shamir_query_builder::filter::value_eq(conditional_false, 0))
                .order_by_asc("qty"),
        )
        .unwrap();
    let conditional_true = shamir_query_builder::val::cond(
        shamir_query_builder::filter::eq(scope.as_ref(), "qty", 7).unwrap(),
        shamir_query_builder::val::lit(1),
        shamir_query_builder::val::lit(0),
    );
    let condition_true_h = ordered
        .try_query(
            "condition_true",
            Query::from("users")
                .with_scope(scope.clone())
                .select(["name", "qty"])
                .where_(shamir_query_builder::filter::value_eq(conditional_true, 1))
                .order_by_asc("qty"),
        )
        .unwrap();
    let response = execute_in_open_tx(
        &ordered.build(),
        &resolver,
        None,
        None,
        &Actor::System,
        "test",
        &mut tx,
    )
    .await
    .unwrap();
    let rows = &response.results[&OpSlot(ordered_h.slot())].records;
    assert_eq!(rows.len(), 3);
    assert_eq!(
        id_row_str(&rows[0], scope.as_ref(), "name"),
        Some("overlay-name-25".to_string())
    );
    assert_eq!(id_row_i64(&rows[0], scope.as_ref(), "qty"), Some(7));
    assert_eq!(
        id_row_str(&rows[1], scope.as_ref(), "name"),
        Some("overlay-name-12".to_string())
    );
    assert_eq!(id_row_i64(&rows[1], scope.as_ref(), "qty"), Some(12));
    assert_eq!(
        id_row_str(&rows[2], scope.as_ref(), "name"),
        Some("overlay-name-37".to_string())
    );
    assert_eq!(id_row_i64(&rows[2], scope.as_ref(), "qty"), Some(37));
    let rows = &response.results[&OpSlot(condition_false_h.slot())].records;
    assert_eq!(rows.len(), 2);
    assert_eq!(id_row_i64(&rows[0], scope.as_ref(), "qty"), Some(12));
    assert_eq!(id_row_i64(&rows[1], scope.as_ref(), "qty"), Some(37));
    let rows = &response.results[&OpSlot(condition_true_h.slot())].records;
    assert_eq!(rows.len(), 1);
    assert_eq!(id_row_i64(&rows[0], scope.as_ref(), "qty"), Some(7));
    let descending = &response.results[&OpSlot(descending_h.slot())].records;
    assert_eq!(descending.len(), 3);
    assert_eq!(
        id_row_str(&descending[0], scope.as_ref(), "name"),
        Some("overlay-name-37".to_string())
    );
    assert_eq!(id_row_i64(&descending[0], scope.as_ref(), "qty"), Some(37));
    assert_eq!(
        id_row_str(&descending[1], scope.as_ref(), "name"),
        Some("overlay-name-12".to_string())
    );
    assert_eq!(id_row_i64(&descending[1], scope.as_ref(), "qty"), Some(12));
    assert_eq!(
        id_row_str(&descending[2], scope.as_ref(), "name"),
        Some("overlay-name-25".to_string())
    );
    assert_eq!(id_row_i64(&descending[2], scope.as_ref(), "qty"), Some(7));

    let mut aggregates = Batch::new();
    let grouped = aggregates
        .try_query(
            "grouped",
            Query::from("users")
                .with_scope(scope.clone())
                .select([
                    shamir_query_builder::select::field(scope.as_ref(), "overlay_group").unwrap(),
                    shamir_query_builder::select::count_all(1),
                    shamir_query_builder::select::sum(scope.as_ref(), "qty", 2).unwrap(),
                    shamir_query_builder::select::min(scope.as_ref(), "qty", 3).unwrap(),
                    shamir_query_builder::select::max(scope.as_ref(), "qty", 4).unwrap(),
                ])
                .group_by("overlay_group"),
        )
        .unwrap();
    let conditional = shamir_query_builder::val::cond(
        shamir_query_builder::filter::eq(scope.as_ref(), "qty", 12).unwrap(),
        shamir_query_builder::val::lit(1),
        shamir_query_builder::val::lit(0),
    );
    let conditional_sum = aggregates
        .try_query(
            "conditional_sum",
            Query::from("users")
                .with_scope(scope.clone())
                .select([shamir_query_builder::select::sum_of(conditional, 0)]),
        )
        .unwrap();
    let response = execute_in_open_tx(
        &aggregates.build(),
        &resolver,
        None,
        None,
        &Actor::System,
        "test",
        &mut tx,
    )
    .await
    .unwrap();
    let rows = &response.results[&OpSlot(grouped.slot())].records;
    // GROUP BY + aggregates fall back to the Name path (is_select_simple
    // returns false), so rows stay `QueryRecord::Direct` name-keyed.
    assert_eq!(rows.len(), 2);
    let mut aggregate_rows = rows
        .iter()
        .map(|row| {
            (
                row.get_value_str("overlay_group").unwrap().to_owned(),
                // Slot-derived labels: `COUNT(*)` -> `count`, `SUM(qty)` ->
                // `sum_qty`, `MIN(qty)`/`MAX(qty)` likewise.
                row.get_value_i64("count").unwrap(),
                row.get_value_i64("sum_qty").unwrap(),
                row.get_value_i64("min_qty").unwrap(),
                row.get_value_i64("max_qty").unwrap(),
            )
        })
        .collect::<Vec<_>>();
    aggregate_rows.sort_unstable();
    assert_eq!(
        aggregate_rows,
        vec![
            ("other".to_string(), 1, 37, 37, 37),
            ("shared".to_string(), 2, 19, 7, 12)
        ]
    );
    assert_eq!(
        response.results[&OpSlot(conditional_sum.slot())].records[0].get_value_i64("sum"),
        Some(1)
    );

    drop(tx);
    drop(guard);
}

#[tokio::test]
async fn interactive_tx_accumulates_writes_across_calls_then_commits() {
    let factory = crate::repo::repo_types::BoxRepoFactory::in_memory();
    let repo = crate::repo::RepoInstance::from_factory(
        "test".into(),
        factory,
        vec![crate::table::TableConfig::new("users")],
    )
    .await
    .unwrap();
    let resolver = TxTestResolver { repo: repo.clone() };
    let tbl = repo.get_table("users").await.unwrap();
    let scope = std::rc::Rc::new(InternerScope::from_table(&tbl, &["name"]).await);

    // BEGIN — mint the interactive tx + its snapshot guard (the server would
    // park both in its registry; here the test holds them).
    let (mut tx, guard) = open_interactive_tx(&repo.core, shamir_tx::IsolationLevel::Snapshot)
        .await
        .unwrap();

    // EXECUTE #1 — stage the first insert. The tx stays OPEN, so the response
    // carries no commit outcome.
    let mut b = Batch::new();
    b.id(1);
    b.try_insert(
        "ins",
        write::insert("users").row(doc().set("name", "alice").unwrap()),
        scope.as_ref(),
    )
    .unwrap();
    let call1 = b.build();
    let r1 = execute_in_open_tx(
        &call1,
        &resolver,
        None,
        None,
        &Actor::System,
        "test",
        &mut tx,
    )
    .await
    .unwrap();
    assert!(
        r1.transaction.is_none(),
        "tx is still open after EXECUTE #1 — no per-call commit outcome"
    );

    // A separate observer must NOT see the uncommitted staged write
    // (snapshot isolation — nothing is durable before COMMIT).
    {
        let stream = tbl.list_stream(64);
        futures::pin_mut!(stream);
        let mut count = 0usize;
        while let Some(b) = stream.next().await {
            count += b.unwrap().len();
        }
        assert_eq!(count, 0, "outside observer sees nothing before commit");
    }

    // EXECUTE #2 — stage a second insert into the SAME open tx.
    let mut b = Batch::new();
    b.id(2);
    b.try_insert(
        "ins",
        write::insert("users").row(doc().set("name", "bob").unwrap()),
        scope.as_ref(),
    )
    .unwrap();
    let call2 = b.build();
    let r2 = execute_in_open_tx(
        &call2,
        &resolver,
        None,
        None,
        &Actor::System,
        "test",
        &mut tx,
    )
    .await
    .unwrap();
    assert!(r2.transaction.is_none(), "tx still open after EXECUTE #2");

    // COMMIT — both calls' writes land together at one commit version.
    let outcome = commit_interactive_tx(&repo.core, tx).await.unwrap();
    assert!(outcome.commit_version > 0, "commit assigns a version");
    // The snapshot guard is released only AFTER commit returned.
    drop(guard);

    // Both records, staged across two SEPARATE EXECUTE calls, are visible.
    let stream = tbl.list_stream(64);
    futures::pin_mut!(stream);
    let mut count = 0usize;
    while let Some(b) = stream.next().await {
        count += b.unwrap().len();
    }
    assert_eq!(
        count, 2,
        "both writes staged across two EXECUTE calls must commit together"
    );
}

#[tokio::test]
async fn interactive_tx_rollback_discards_staged_writes() {
    let factory = crate::repo::repo_types::BoxRepoFactory::in_memory();
    let repo = crate::repo::RepoInstance::from_factory(
        "test".into(),
        factory,
        vec![crate::table::TableConfig::new("users")],
    )
    .await
    .unwrap();
    let resolver = TxTestResolver { repo: repo.clone() };

    let tbl = repo.get_table("users").await.unwrap();
    let scope = std::rc::Rc::new(InternerScope::from_table(&tbl, &["name"]).await);

    let (mut tx, guard) = open_interactive_tx(&repo.core, shamir_tx::IsolationLevel::Snapshot)
        .await
        .unwrap();

    let mut b = Batch::new();
    b.id(1);
    b.try_insert(
        "ins",
        write::insert("users").row(doc().set("name", "ghost").unwrap()),
        scope.as_ref(),
    )
    .unwrap();
    let call = b.build();
    execute_in_open_tx(
        &call,
        &resolver,
        None,
        None,
        &Actor::System,
        "test",
        &mut tx,
    )
    .await
    .unwrap();

    // ROLLBACK = drop the parked tx (RAII rollback, no storage side effects),
    // then release the snapshot.
    drop(tx);
    drop(guard);

    // Nothing was committed — a fresh scan sees no records.
    let tbl = repo.get_table("users").await.unwrap();
    let stream = tbl.list_stream(64);
    futures::pin_mut!(stream);
    let mut count = 0usize;
    while let Some(b) = stream.next().await {
        count += b.unwrap().len();
    }
    assert_eq!(
        count, 0,
        "a rolled-back interactive tx must leave nothing durable"
    );
}

// ============================================================================
// Phase B Stage 9 — SSI read-set ACCUMULATES across multiple TxExecute calls.
// ============================================================================
#[tokio::test]
async fn interactive_ssi_write_skew_across_calls_one_aborts() {
    let factory = crate::repo::repo_types::BoxRepoFactory::in_memory();
    let repo = crate::repo::RepoInstance::from_factory(
        "test".into(),
        factory,
        vec![crate::table::TableConfig::new("users")],
    )
    .await
    .unwrap();
    let resolver = TxTestResolver { repo: repo.clone() };

    // Seed two named rows so an UPDATE can target one by field.
    let tbl = repo.get_table("users").await.unwrap();
    let interner = tbl.interner().get().await.unwrap();
    let name_id = match interner.touch_ind("name").unwrap() {
        TouchInd::Exists(k) | TouchInd::New(k) => k.id(),
    };
    let val_id = match interner.touch_ind("val").unwrap() {
        TouchInd::Exists(k) | TouchInd::New(k) => k.id(),
    };
    tbl.interner().persist().await.unwrap();
    let scope = std::rc::Rc::new(InternerScope::from_table(&tbl, &["name", "val"]).await);
    let mk_row = |name: &str| {
        let mut m = shamir_types::types::common::new_map_wc(2);
        m.insert(
            shamir_types::core::interner::InternerKey::new(name_id),
            shamir_types::types::value::InnerValue::Str(name.into()),
        );
        m.insert(
            shamir_types::core::interner::InternerKey::new(val_id),
            shamir_types::types::value::InnerValue::Str("initial".into()),
        );
        shamir_types::types::value::InnerValue::Map(m)
    };
    tbl.insert(&mk_row("alice")).await.unwrap();
    tbl.insert(&mk_row("bob")).await.unwrap();

    // BEGIN two interactive Serializable txs.
    let (mut tx_a, guard_a) =
        open_interactive_tx(&repo.core, shamir_tx::IsolationLevel::Serializable)
            .await
            .unwrap();
    let (mut tx_b, guard_b) =
        open_interactive_tx(&repo.core, shamir_tx::IsolationLevel::Serializable)
            .await
            .unwrap();

    // Call #1 on EACH tx: SELECT every users row -> recorded into that tx's
    // read_set via the tx-aware read path.
    let mut b = Batch::new();
    b.id(1);
    let r = b
        .try_query("r", Query::from("users").with_scope(scope.clone()))
        .unwrap();
    let select_req = b.build();

    let ra1 = execute_in_open_tx(
        &select_req,
        &resolver,
        None,
        None,
        &Actor::System,
        "test",
        &mut tx_a,
    )
    .await
    .unwrap();
    assert!(ra1.transaction.is_none(), "tx_a still open after call #1");
    assert_eq!(
        ra1.results[&OpSlot(r.slot())].records.len(),
        2,
        "tx_a SELECT sees both seeded rows"
    );

    let rb1 = execute_in_open_tx(
        &select_req,
        &resolver,
        None,
        None,
        &Actor::System,
        "test",
        &mut tx_b,
    )
    .await
    .unwrap();
    assert!(rb1.transaction.is_none(), "tx_b still open after call #1");
    assert_eq!(
        rb1.results[&OpSlot(r.slot())].records.len(),
        2,
        "tx_b SELECT sees both seeded rows"
    );

    // Call #2 on EACH tx: UPDATE the row the OTHER tx also read.
    let mut b = Batch::new();
    b.id(2);
    b.try_update(
        "w",
        write::update("users")
            .scoped(scope.clone())
            .where_(shamir_query_builder::filter::eq(scope.as_ref(), "name", "alice").unwrap())
            .set(doc().set("val", "a2").unwrap()),
    )
    .unwrap();
    let update_alice = b.build();

    let mut b = Batch::new();
    b.id(2);
    b.try_update(
        "w",
        write::update("users")
            .scoped(scope.clone())
            .where_(shamir_query_builder::filter::eq(scope.as_ref(), "name", "bob").unwrap())
            .set(doc().set("val", "b2").unwrap()),
    )
    .unwrap();
    let update_bob = b.build();

    let _ra2 = execute_in_open_tx(
        &update_alice,
        &resolver,
        None,
        None,
        &Actor::System,
        "test",
        &mut tx_a,
    )
    .await
    .unwrap();
    let _rb2 = execute_in_open_tx(
        &update_bob,
        &resolver,
        None,
        None,
        &Actor::System,
        "test",
        &mut tx_b,
    )
    .await
    .unwrap();

    // COMMIT tx_a first — succeeds.
    let oa = commit_interactive_tx(&repo.core, tx_a).await;
    assert!(
        oa.is_ok(),
        "tx_a must commit cleanly; got {:?}",
        oa.as_ref().err()
    );
    drop(guard_a);

    // COMMIT tx_b — MUST abort with SsiConflict.
    let ob = commit_interactive_tx(&repo.core, tx_b).await;
    match ob {
        Err(crate::tx::CommitError::SsiConflict { .. }) => {}
        other => panic!(
            "tx_b MUST abort with SsiConflict — recorded read from call #1 \
             must outlive that call inside the parked TxContext and be \
             validated at commit. Got {:?}",
            other
                .as_ref()
                .map(|_| "Ok(committed)")
                .map_err(|e| format!("Err({:?})", e)),
        ),
    }
    drop(guard_b);
}

// ============================================================================
// Phase B Stage 10 — concurrency + recovery tests for interactive tx
// ============================================================================

/// (a) Two interactive SI transactions race — each accumulates writes across
/// TWO `execute_in_open_tx` calls (the load-bearing Phase-B property), then
/// both commit.
#[tokio::test]
async fn two_interactive_si_txs_race_last_commit_wins() {
    let factory = crate::repo::repo_types::BoxRepoFactory::in_memory();
    let repo = crate::repo::RepoInstance::from_factory(
        "test".into(),
        factory,
        vec![crate::table::TableConfig::new("users")],
    )
    .await
    .unwrap();
    let resolver = TxTestResolver { repo: repo.clone() };

    // Seed a baseline row OUTSIDE any tx.
    let tbl = repo.get_table("users").await.unwrap();
    let scope = std::rc::Rc::new(InternerScope::from_table(&tbl, &["name"]).await);
    let mut sb = Batch::new();
    sb.id(0);
    sb.try_insert(
        "seed",
        write::insert("users").row(doc().set("name", "baseline").unwrap()),
        scope.as_ref(),
    )
    .unwrap();
    let seed_req = sb.build();
    let seed_resp = execute_batch(&seed_req, &resolver, None, None, Actor::System, "test").await;
    assert!(
        seed_resp.is_ok(),
        "seeding baseline row failed: {:?}",
        seed_resp.err()
    );

    // BEGIN two interactive SI txs.
    let (mut tx_a, guard_a) = open_interactive_tx(&repo.core, shamir_tx::IsolationLevel::Snapshot)
        .await
        .unwrap();
    let (mut tx_b, guard_b) = open_interactive_tx(&repo.core, shamir_tx::IsolationLevel::Snapshot)
        .await
        .unwrap();

    // Each tx does TWO execute calls (proves state accumulates across calls).
    let mk_ins = |id: u64, name: &str| -> crate::query::batch::BatchRequest {
        let mut b = Batch::new();
        b.id(id);
        b.try_insert(
            "ins",
            write::insert("users").row(doc().set("name", name).unwrap()),
            scope.as_ref(),
        )
        .unwrap();
        b.build()
    };
    let ins_a1 = mk_ins(1, "a1");
    let ins_a2 = mk_ins(2, "a2");
    let ins_b1 = mk_ins(3, "b1");
    let ins_b2 = mk_ins(4, "b2");

    // Interleave the calls.
    execute_in_open_tx(
        &ins_a1,
        &resolver,
        None,
        None,
        &Actor::System,
        "test",
        &mut tx_a,
    )
    .await
    .unwrap();
    execute_in_open_tx(
        &ins_b1,
        &resolver,
        None,
        None,
        &Actor::System,
        "test",
        &mut tx_b,
    )
    .await
    .unwrap();
    execute_in_open_tx(
        &ins_a2,
        &resolver,
        None,
        None,
        &Actor::System,
        "test",
        &mut tx_a,
    )
    .await
    .unwrap();
    execute_in_open_tx(
        &ins_b2,
        &resolver,
        None,
        None,
        &Actor::System,
        "test",
        &mut tx_b,
    )
    .await
    .unwrap();

    // tx_a commits first → version V_a. tx_b commits second → version V_b > V_a.
    let o_a = commit_interactive_tx(&repo.core, tx_a).await.unwrap();
    drop(guard_a);
    let o_b = commit_interactive_tx(&repo.core, tx_b).await.unwrap();
    drop(guard_b);
    assert!(
        o_b.commit_version > o_a.commit_version,
        "second-committing interactive SI tx assigns a higher version \
         (last-commit-wins ordering)"
    );

    // Both txs' writes survive (SI permits both): 1 baseline + 4 inserts = 5.
    let stream = tbl.list_stream(64);
    futures::pin_mut!(stream);
    let mut count = 0usize;
    while let Some(b) = stream.next().await {
        count += b.unwrap().len();
    }
    assert_eq!(
        count, 5,
        "both interactive SI txs committed (1 seed + 2 + 2)"
    );
}

/// (b) Crash mid-interactive-tx leaves NOTHING durable.
#[tokio::test]
async fn crash_mid_interactive_tx_leaves_no_durable_footprint() {
    let underlying = Arc::new(InMemoryRepo::new());

    // === ORIGINAL PROCESS ===
    {
        let repo = crate::repo::RepoInstance::new(
            "r".into(),
            crate::repo::BoxRepo::InMemory(Arc::clone(&underlying)),
            vec![crate::table::TableConfig::new("users")],
        );
        let resolver = TxTestResolver { repo: repo.clone() };
        let tbl = repo.get_table("users").await.unwrap();
        let scope = std::rc::Rc::new(InternerScope::from_table(&tbl, &["name"]).await);

        let (mut tx, _guard) = open_interactive_tx(&repo.core, shamir_tx::IsolationLevel::Snapshot)
            .await
            .unwrap();

        // Stage writes across TWO execute calls.
        let mut b1 = Batch::new();
        b1.id(1);
        b1.try_insert(
            "ins",
            write::insert("users").row(doc().set("name", "alpha").unwrap()),
            scope.as_ref(),
        )
        .unwrap();
        let c1 = b1.build();

        let mut b2 = Batch::new();
        b2.id(2);
        b2.try_insert(
            "ins",
            write::insert("users").row(doc().set("name", "beta").unwrap()),
            scope.as_ref(),
        )
        .unwrap();
        let c2 = b2.build();

        execute_in_open_tx(&c1, &resolver, None, None, &Actor::System, "test", &mut tx)
            .await
            .unwrap();
        execute_in_open_tx(&c2, &resolver, None, None, &Actor::System, "test", &mut tx)
            .await
            .unwrap();

        // Sanity: while tx is open, BEFORE commit, the WAL has no entry
        // (the WAL append runs only in commit Phase 4).
        let wal = repo.repo_wal().await.unwrap();
        assert!(
            wal.recover().await.unwrap().is_empty(),
            "no WAL entry exists pre-commit — the append runs only in Phase 4"
        );

        // === CRASH === drop tx + guard + repo WITHOUT calling
        // commit_interactive_tx.
        drop(tx);
        drop(_guard);
        drop(resolver);
        drop(repo);
    }

    // === RESTART === fresh RepoInstance over the SAME underlying storage.
    let repo = crate::repo::RepoInstance::new(
        "r".into(),
        crate::repo::BoxRepo::InMemory(Arc::clone(&underlying)),
        vec![crate::table::TableConfig::new("users")],
    );

    // (1) No WAL entry survives — none was ever written.
    let wal = repo.repo_wal().await.unwrap();
    assert!(
        wal.recover().await.unwrap().is_empty(),
        "crash before any commit leaves no WAL entry"
    );

    // (2) Recovery is a no-op.
    let replayed = repo.recover_v2_inflight().await.unwrap();
    assert_eq!(
        replayed, 0,
        "recovery has nothing to replay — interactive tx never reached the WAL"
    );

    // (3) Nothing materialized — the table is empty.
    let tbl = repo.get_table("users").await.unwrap();
    let stream = tbl.list_stream(64);
    futures::pin_mut!(stream);
    let mut count = 0usize;
    while let Some(b) = stream.next().await {
        count += b.unwrap().len();
    }
    assert_eq!(
        count, 0,
        "a crash mid-interactive-tx must leave NOTHING durable \
         (no wal.begin → clean abort)"
    );
}

// ============================================================================
// #670 — `execute_in_open_tx` must enforce the filter-nesting-depth DoS
// guard, exactly like `execute_batch_impl`/`run_nested_body_in_outer_tx`
// already do. Before the fix, `execute_in_open_tx` called `BatchPlanner::plan`
// + `validate_tables` but never `validate_filter_depth`, letting an
// interactive-tx client submit an arbitrarily deeply nested filter.
// ============================================================================

/// Build a `Filter::Not` chain `depth` levels deep, wrapping a trivial
/// `IsNotNull` leaf — the cheapest way to exceed `MAX_FILTER_DEPTH` (64)
/// without needing real field data.
fn deeply_nested_not_filter(depth: usize, leaf: FieldTarget) -> Filter {
    let mut f = Filter::IsNotNull { field: vec![leaf] };
    for _ in 0..depth {
        f = Filter::Not {
            filter: Box::new(f),
        };
    }
    f
}

#[tokio::test]
async fn execute_in_open_tx_rejects_deeply_nested_filter() {
    let factory = crate::repo::repo_types::BoxRepoFactory::in_memory();
    let repo = crate::repo::RepoInstance::from_factory(
        "test".into(),
        factory,
        vec![crate::table::TableConfig::new("users")],
    )
    .await
    .unwrap();
    let resolver = TxTestResolver { repo: repo.clone() };

    let users = repo.get_table("users").await.unwrap();
    let scope = std::rc::Rc::new(InternerScope::from_table(&users, &["x"]).await);

    let (mut tx, guard) = open_interactive_tx(&repo.core, shamir_tx::IsolationLevel::Snapshot)
        .await
        .unwrap();

    let mut b = Batch::new();
    b.id(1);
    b.try_query(
        "r",
        Query::from("users")
            .with_scope(scope.clone())
            .where_(deeply_nested_not_filter(100, target(scope.as_ref(), "x"))),
    )
    .unwrap();
    let req = b.build();

    let err = execute_in_open_tx(&req, &resolver, None, None, &Actor::System, "test", &mut tx)
        .await
        .expect_err(
            "a filter nesting 100 levels deep (> MAX_FILTER_DEPTH=64) must be \
             rejected by execute_in_open_tx, exactly like execute_batch already \
             rejects it",
        );
    assert!(
        matches!(err, BatchError::QueryError { .. }),
        "expected a QueryError naming the nesting-depth violation, got {:?}",
        err
    );

    drop(tx);
    drop(guard);
}

/// Overflow seam: the `execute_batch` depth-guard parity regression lives
/// in `ops/overflow/` (that folder had room under its entry cap; `tx/`
/// did not) but stays nested here for scope/helper access.
#[path = "../ops/overflow/interactive_tx_depth_parity_tests.rs"]
mod depth_parity_overflow;
