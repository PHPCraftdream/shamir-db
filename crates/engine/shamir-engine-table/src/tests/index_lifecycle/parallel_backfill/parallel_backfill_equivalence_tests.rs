//! Task #2202 — serial-vs-parallel INDEX-equivalence tests (acceptance gap
//! closure). For every CREATE INDEX family (regular, unique, sorted) and
//! every small key space (empty, one row, uniform/repeated, values-skewed) the SAME
//! table is built twice: once through the serial scan fallback and once
//! through the forced parallel chunked branch (`TEST_FORCE_PARALLEL_BACKFILL`,
//! reusing the #2200 `split_over` machinery). Between the two builds the
//! index is dropped, so record ids are identical and the comparison is
//! apples-to-apples on the SAME physical table.
//!
//! The comparison observes ACTUAL index content, not just lifecycle flags:
//!   * regular  — `IndexManager::lookup_by_index` posting sets per value,
//!     compared against the ground-truth record ids captured at insert time;
//!   * unique   — `IndexManager::lookup_by_unique_index` per value (the
//!     success spaces are duplicate-free by construction; the repeated-value
//!     duplicate case stays covered by the negative control in
//!     `parallel_backfill_index_tests`);
//!   * sorted   — the ORDERED lookup APIs (`lookup_first_k` / `lookup_last_k`
//!     / `lookup_min` / `lookup_max`), compared against the value-sorted
//!     ground-truth ordering and across builds.
//!
//! Global-seam note: `TEST_FORCE_PARALLEL_BACKFILL` and `TEST_SPLIT_OVER_CALLS`
//! are crate-global `#[cfg(test)]` state; every test here is
//! `#[serial_test::serial]`.

use std::collections::BTreeMap;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::Arc;

use shamir_index::state::IndexState;
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::{RecordKey, Store};
use shamir_tx::{MvccStore, RepoTxGate};
use shamir_types::core::interner::TouchInd;
use shamir_types::types::common::new_map;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;

use crate::table_manager::backfill_record_scan::TEST_FORCE_PARALLEL_BACKFILL;
use crate::table_manager::accessors::chunked_snapshot_scan::TEST_SPLIT_OVER_CALLS;
use crate::table_manager::TableManager;

async fn make_mvcc_table() -> (TableManager, Arc<MvccStore>) {
    let data: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let info: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let history: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let base = TableManager::create("t".into(), data, info).await.unwrap();
    let gate = Arc::new(RepoTxGate::fresh());
    let mvcc = Arc::new(MvccStore::new(history, Arc::clone(&gate)));
    (base.with_mvcc_store(Arc::clone(&mvcc)), mvcc)
}

async fn intern_field(
    tbl: &TableManager,
    field: &str,
) -> shamir_types::core::interner::InternerKey {
    let interner = tbl.interner().get().await.unwrap();
    let key = interner.touch_ind(field).unwrap().into_key();
    tbl.interner().persist().await.unwrap();
    key
}

async fn insert_with_value(tbl: &TableManager, field: &str, value: &str) -> RecordId {
    let key = intern_field(tbl, field).await;
    let mut m = new_map();
    m.insert(key, InnerValue::Str(value.to_string()));
    tbl.insert(&InnerValue::Map(m)).await.unwrap()
}

/// Interned u64 id of an index name (the lookup APIs key on it).
async fn interned_id(tbl: &TableManager, name: &str) -> u64 {
    let interner = tbl.interner().get().await.unwrap();
    match interner.touch_ind(name).unwrap() {
        TouchInd::Exists(k) | TouchInd::New(k) => k.id(),
    }
}

/// Key spaces: empty, single row, uniform with repeated values, skewed
/// distribution of the indexed FIELD VALUES (5-vs-1). NOTE: this is skew in
/// the indexed values only — record ids here come from `insert_with_value`
/// (sequential auto ids), so the RECORD-ID key distribution stays uniform.
/// Skew in the record-ID BYTES (what `split_key_space` partitions) is
/// covered by `spread_record_ids_all_families_parallel_matches_serial`
/// below. Very few rows — the forced seam lifts the SIZE gate only, so the
/// chunked branch still runs (chunk count = min(4·workers, estimate) ≥ 2
/// for every non-empty space here).
const SPACES: &[(&str, &[&str])] = &[
    ("empty", &[]),
    ("one_row", &["only"]),
    ("uniform_repeated", &["u", "v", "u", "v", "u", "v"]),
    (
        "skewed_field_values",
        &["hot", "hot", "hot", "hot", "hot", "cold"],
    ),
];

/// Unique-index key spaces: duplicate-free by construction (a repeated value
/// would fail the build — that case is the negative control in
/// `parallel_backfill_index_tests`). Uniform = one occurrence per key; the
/// "skewed_field_values" shape degenerates to uniform for a single-field
/// UNIQUE index, so only the distinct-value shapes are listed.
const UNIQUE_SPACES: &[(&str, &[&str])] = &[
    ("empty", &[]),
    ("one_row", &["only"]),
    ("uniform_distinct", &["k0", "k1", "k2", "k3", "k4", "k5"]),
];

async fn observe_regular(
    tbl: &TableManager,
    index: &str,
    values: &[&str],
) -> BTreeMap<String, Vec<RecordId>> {
    let name_id = interned_id(tbl, index).await;
    let mut out = BTreeMap::new();
    for v in values {
        let probe = [InnerValue::Str((*v).to_string())];
        let ids = tbl
            .index_manager_ref()
            .lookup_by_index(name_id, &probe)
            .await
            .unwrap();
        // `lookup_by_index` is `Option<Arc<[RecordId]>>` — `None` is the
        // reader-drain window, unwrapped EXPLICITLY before iterating
        // (reviewer finding #1).
        let ids: Vec<RecordId> = ids
            .expect("posting probe must not land in a reader-drain window")
            .iter()
            .copied()
            .collect();
        out.insert((*v).to_string(), ids);
    }
    out
}

async fn observe_unique(
    tbl: &TableManager,
    index: &str,
    values: &[&str],
) -> BTreeMap<String, Option<RecordId>> {
    let name_id = interned_id(tbl, index).await;
    let mut out = BTreeMap::new();
    for v in values {
        let probe = [InnerValue::Str((*v).to_string())];
        let found = tbl
            .index_manager_ref()
            .lookup_by_unique_index(name_id, &probe)
            .await
            .unwrap();
        out.insert((*v).to_string(), found);
    }
    out
}

/// Ground-truth regular postings: value → ascending record ids.
fn regular_ground_truth(values: &[&str], rids: &[RecordId]) -> BTreeMap<String, Vec<RecordId>> {
    let mut out: BTreeMap<String, Vec<RecordId>> = BTreeMap::new();
    for (v, rid) in values.iter().zip(rids.iter()) {
        out.entry((*v).to_string()).or_default().push(*rid);
    }
    for ids in out.values_mut() {
        ids.sort();
    }
    out
}

/// Ground-truth sorted order: record ids ascending by (value, insertion id).
fn sorted_ground_truth(values: &[&str], rids: &[RecordId]) -> Vec<RecordId> {
    let mut pairs: Vec<(&str, RecordId)> =
        values.iter().copied().zip(rids.iter().copied()).collect();
    pairs.sort();
    pairs.into_iter().map(|(_, rid)| rid).collect()
}

// ─────────────────────────────────────────────────────────────────────────────
// Lifecycle state flags / instance epochs, serial vs parallel (reviewer
// finding #5): each build's published definition is compared for Ready state
// and a minted instance epoch. `instance_epoch` is an in-memory identity
// minted per REGISTRATION (a fresh monotonic value per build), so the strict
// cross-build comparison is on the FLAG tuple shape — both Ready, both with
// a nonzero epoch — not on the raw epoch numbers (which differ by
// construction between the two registrations).
// ─────────────────────────────────────────────────────────────────────────────

/// Observed lifecycle flags of a definition: (is Ready, instance epoch).
type FamilyFlags = (bool, u64);

async fn regular_family_flags(tbl: &TableManager, name_id: u64) -> FamilyFlags {
    let def = tbl
        .index_manager_ref()
        .iter_indexes()
        .find(|d| d.name_interned == name_id)
        .unwrap_or_else(|| panic!("regular index {name_id} must be registered"));
    (matches!(def.state, IndexState::Ready), def.instance_epoch)
}

async fn unique_family_flags(tbl: &TableManager, name_id: u64) -> FamilyFlags {
    let def = tbl
        .index_manager_ref()
        .iter_unique_indexes()
        .find(|d| d.name_interned == name_id)
        .unwrap_or_else(|| panic!("unique index {name_id} must be registered"));
    (matches!(def.state, IndexState::Ready), def.instance_epoch)
}

async fn sorted_family_flags(tbl: &TableManager, name_id: u64) -> FamilyFlags {
    let def = tbl
        .sorted_indexes()
        .find_by_name_interned(name_id)
        .unwrap_or_else(|| panic!("sorted index {name_id} must be registered"));
    (matches!(def.state, IndexState::Ready), def.instance_epoch)
}

/// The sorted index's durable `ready_at_version` floor (validity-checked
/// against the captured last row commit version in the sorted builds).
async fn sorted_ready_at(tbl: &TableManager, name_id: u64) -> u64 {
    tbl.sorted_indexes()
        .find_by_name_interned(name_id)
        .unwrap_or_else(|| panic!("sorted index {name_id} must be registered"))
        .ready_at_version
}

/// Sorted-build `ready_at_version` validity: the published floor must be at
/// least the captured last row commit version, and NONZERO whenever that
/// version is nonzero. An actually empty table whose final committed version
/// is 0 legitimately publishes the floor 0 — there is no row commit to
/// cover, so 0 is the valid floor there (per `mark_ready_at`'s contract the
/// floor is the table watermark sampled after the backfill drained).
async fn assert_sorted_ready_at_valid(ready_at: u64, last_commit: u64, label: &str) {
    assert!(
        ready_at >= last_commit,
        "{label}: ready_at_version {ready_at} must be >= the last row commit \
         version {last_commit}"
    );
    if last_commit > 0 {
        assert!(
            ready_at > 0,
            "{label}: ready_at_version must be nonzero when the table has \
             committed rows"
        );
    }
}

/// Serial-vs-parallel comparison of the published lifecycle flags: both
/// builds must be Ready and both must carry a minted (nonzero) instance
/// epoch. Epoch EQUALITY is deliberately NOT asserted: each build registers
/// a fresh instance, so epochs come from distinct registrations and need
/// not relate to each other — only their readiness and non-zeroness are
/// sound to compare across builds.
fn assert_flags_equivalent(serial: FamilyFlags, parallel: FamilyFlags, label: &str) {
    assert_eq!(
        serial.0, parallel.0,
        "{label}: serial and parallel builds must publish the SAME state flag (Ready)"
    );
    assert!(
        serial.0,
        "{label}: the serial build must publish Ready state"
    );
    assert!(
        serial.1 > 0 && parallel.1 > 0,
        "{label}: both builds must carry a minted (nonzero) instance epoch"
    );
}

#[tokio::test]
#[serial_test::serial]
async fn regular_index_parallel_rebuild_postings_match_serial_and_truth() {
    for (label, values) in SPACES.iter().copied() {
        let (tbl, mvcc) = make_mvcc_table().await;
        let mut rids = Vec::new();
        for v in values {
            rids.push(insert_with_value(&tbl, "tag", v).await);
        }
        mvcc.drain_to_history().await.unwrap();
        let truth = regular_ground_truth(values, &rids);

        // Serial build (small estimate → zero chunk splits).
        TEST_FORCE_PARALLEL_BACKFILL.store(false, Relaxed);
        TEST_SPLIT_OVER_CALLS.store(0, Relaxed);
        tbl.create_index("tag_idx", &["tag"]).await.unwrap();
        let serial = observe_regular(&tbl, "tag_idx", values).await;
        assert_eq!(
            TEST_SPLIT_OVER_CALLS.load(Relaxed),
            0,
            "{label}: serial build must not route through split_over"
        );
        assert_eq!(&serial, &truth, "{label}: serial postings vs ground truth");
        let tag_idx_id = interned_id(&tbl, "tag_idx").await;
        let serial_flags = regular_family_flags(&tbl, tag_idx_id).await;

        // Drop, then rebuild through the forced parallel chunked branch on
        // the SAME table — identical record ids, identical expected postings.
        tbl.drop_index("tag_idx", None).await.unwrap();
        TEST_SPLIT_OVER_CALLS.store(0, Relaxed);
        TEST_FORCE_PARALLEL_BACKFILL.store(true, Relaxed);
        tbl.create_index("tag_idx", &["tag"]).await.unwrap();
        TEST_FORCE_PARALLEL_BACKFILL.store(false, Relaxed);
        assert!(
            TEST_SPLIT_OVER_CALLS.load(Relaxed) >= 1,
            "{label}: rebuild must run the parallel chunked branch"
        );
        let parallel = observe_regular(&tbl, "tag_idx", values).await;
        assert_eq!(
            parallel, serial,
            "{label}: parallel postings must be IDENTICAL to serial"
        );
        assert_eq!(
            parallel, truth,
            "{label}: parallel postings vs ground truth"
        );
        assert_flags_equivalent(
            serial_flags,
            regular_family_flags(&tbl, tag_idx_id).await,
            label,
        );
    }
}

#[tokio::test]
#[serial_test::serial]
async fn unique_index_parallel_rebuild_lookups_match_serial_and_truth() {
    for (label, values) in UNIQUE_SPACES.iter().copied() {
        let (tbl, mvcc) = make_mvcc_table().await;
        let mut truth: BTreeMap<String, Option<RecordId>> = BTreeMap::new();
        for v in values {
            let rid = insert_with_value(&tbl, "email", v).await;
            truth.insert((*v).to_string(), Some(rid));
        }
        mvcc.drain_to_history().await.unwrap();

        // Serial build.
        TEST_FORCE_PARALLEL_BACKFILL.store(false, Relaxed);
        tbl.create_unique_index("email_uniq", &["email"])
            .await
            .unwrap();
        let serial = observe_unique(&tbl, "email_uniq", values).await;
        assert_eq!(&serial, &truth, "{label}: serial unique lookups vs truth");
        let uniq_id = interned_id(&tbl, "email_uniq").await;
        let serial_flags = unique_family_flags(&tbl, uniq_id).await;

        // Drop, rebuild parallel on the SAME table.
        tbl.drop_unique_index("email_uniq", None).await.unwrap();
        TEST_SPLIT_OVER_CALLS.store(0, Relaxed);
        TEST_FORCE_PARALLEL_BACKFILL.store(true, Relaxed);
        tbl.create_unique_index("email_uniq", &["email"])
            .await
            .unwrap();
        TEST_FORCE_PARALLEL_BACKFILL.store(false, Relaxed);
        assert!(
            TEST_SPLIT_OVER_CALLS.load(Relaxed) >= 1,
            "{label}: rebuild must run the parallel chunked branch"
        );
        let parallel = observe_unique(&tbl, "email_uniq", values).await;
        assert_eq!(
            parallel, serial,
            "{label}: parallel unique lookups must be IDENTICAL to serial"
        );
        assert_eq!(parallel, truth, "{label}: parallel unique lookups vs truth");
        assert_flags_equivalent(
            serial_flags,
            unique_family_flags(&tbl, uniq_id).await,
            label,
        );
    }
}

#[tokio::test]
#[serial_test::serial]
async fn sorted_index_parallel_rebuild_ordered_lookups_match_serial_and_truth() {
    for (label, values) in SPACES.iter().copied() {
        let (tbl, mvcc) = make_mvcc_table().await;
        let mut rids = Vec::new();
        for v in values {
            rids.push(insert_with_value(&tbl, "score", v).await);
        }
        mvcc.drain_to_history().await.unwrap();
        // Sorted `ready_at_version` validity floor: the last row commit
        // version BEFORE either build runs (no MVCC writes happen inside a
        // build, so it cannot advance past this in either branch).
        let last_commit = mvcc.current_committed_version();
        let truth = sorted_ground_truth(values, &rids);

        // Serial build.
        TEST_FORCE_PARALLEL_BACKFILL.store(false, Relaxed);
        tbl.create_sorted_index_with_include("score_idx", &["score"], Vec::new())
            .await
            .unwrap();
        let serial = observe_sorted(&tbl, "score_idx").await;
        assert_eq!(serial.0, truth, "{label}: serial ordered scan vs truth");
        let score_idx_id = interned_id(&tbl, "score_idx").await;
        let serial_flags = sorted_family_flags(&tbl, score_idx_id).await;
        assert_sorted_ready_at_valid(
            sorted_ready_at(&tbl, score_idx_id).await,
            last_commit,
            &format!("{label}/serial"),
        )
        .await;

        // Drop, rebuild parallel on the SAME table.
        tbl.drop_sorted_index("score_idx", None).await.unwrap();
        TEST_SPLIT_OVER_CALLS.store(0, Relaxed);
        TEST_FORCE_PARALLEL_BACKFILL.store(true, Relaxed);
        tbl.create_sorted_index_with_include("score_idx", &["score"], Vec::new())
            .await
            .unwrap();
        TEST_FORCE_PARALLEL_BACKFILL.store(false, Relaxed);
        assert!(
            TEST_SPLIT_OVER_CALLS.load(Relaxed) >= 1,
            "{label}: rebuild must run the parallel chunked branch"
        );
        let parallel = observe_sorted(&tbl, "score_idx").await;
        assert_eq!(
            parallel, serial,
            "{label}: parallel ORDERED results must be IDENTICAL to serial"
        );
        assert_eq!(parallel.0, truth, "{label}: parallel ordered scan vs truth");
        assert_sorted_ready_at_valid(
            sorted_ready_at(&tbl, score_idx_id).await,
            last_commit,
            &format!("{label}/parallel"),
        )
        .await;
        assert_flags_equivalent(
            serial_flags,
            sorted_family_flags(&tbl, score_idx_id).await,
            label,
        );
    }
}

/// Full ordered observation of a sorted index via its ordered lookup APIs:
/// (first_k over the whole space, last_k over the whole space, min, max).
async fn observe_sorted(
    tbl: &TableManager,
    index: &str,
) -> (
    Vec<RecordId>,
    Vec<RecordId>,
    Option<RecordId>,
    Option<RecordId>,
) {
    let name_id = interned_id(tbl, index).await;
    let sorted = tbl.sorted_indexes();
    let first = sorted.lookup_first_k(name_id, 128).await.unwrap();
    let last = sorted.lookup_last_k(name_id, 128).await.unwrap();
    let min = sorted.lookup_min(name_id).await.unwrap();
    let max = sorted.lookup_max(name_id).await.unwrap();
    (first, last, min, max)
}

// ─────────────────────────────────────────────────────────────────────────────
// Record-ID spread (what `split_key_space` actually partitions)
// ─────────────────────────────────────────────────────────────────────────────

/// Deterministic skewed 16-byte `RecordId` over EXPLICIT bytes: `[0u8; 16]`
/// with byte 0 set to the cluster marker and byte 15 to a distinct index.
/// `split_over` always calls `split_key_space(None, None, ..)` (unknown
/// bounds), which lays a UNIFORM grid over the whole u128 key space; with
/// chunk count = min(4·workers, rows) ≥ 4, the first boundary sits at
/// ⌈2^128/count⌉ ≥ 1/6 of the space. Byte 0 = 0x01 is far below every
/// boundary for count up to 6, so all five cluster ids land in the FIRST
/// chunk; byte 0 = 0x80 is about half the keyspace (not ≥ 3/4), so for
/// count 4 it falls in the third chunk — a distinct, later chunk than the
/// first — and stays in a distinct (later) chunk for counts 5 and 6. The
/// row estimate is fixed at 6, so the actual chunk count is
/// min(4·workers, 6), i.e. 4 or 6 for any worker count ≥ 1. This makes the
/// 5-vs-1 record-ID skew real at the key level, not just in field
/// values. Index in byte 15 keeps the ids unique and strictly ordered
/// within each cluster.
fn spread_record_id(cluster: u8, index: u8) -> RecordId {
    let mut bytes = [0u8; 16];
    bytes[0] = cluster;
    bytes[15] = index;
    RecordId(bytes)
}

/// Insert `{field: value}` under an EXPLICIT record id — the same direct
/// MVCC write pattern as `read/streaming/chunked_tx_scan_tests.rs`.
async fn insert_with_explicit_id(
    mvcc: &Arc<MvccStore>,
    field_key: &shamir_types::core::interner::InternerKey,
    id: RecordId,
    value: &str,
) {
    let mut m = new_map();
    m.insert(
        field_key.clone(),
        InnerValue::Str(value.to_string()),
    );
    mvcc.set_versioned(
        RecordKey::from_slice(id.as_bytes()),
        InnerValue::Map(m).to_bytes().unwrap(),
    )
    .await
    .unwrap();
}

/// Table with 6 rows at deliberately skewed record ids (5 clustered with
/// byte 0 = 0x01 in the first chunk of the whole-space uniform grid, 1 with
/// byte 0 = 0x80 in the final chunk) and DISTINCT indexed values `v0..v5`.
/// See `spread_record_id` for why the two clusters provably fall into
/// different chunks for every worker count ≥ 1 (chunk count =
/// min(4·workers, 6) ≥ 4). Explicit-id writes bypass `insert`, so the cheap record
/// counter would otherwise read 0 → a single whole-space chunk; the counter
/// is set to 6, which is BOTH the estimate `split_over` needs for a
/// multi-chunk split and the correct row count. Returns the table, store and
/// the record ids in insert order.
async fn make_spread_id_table() -> (
    TableManager,
    Arc<MvccStore>,
    Vec<RecordId>,
    shamir_types::core::interner::InternerKey,
) {
    let (tbl, mvcc) = make_mvcc_table().await;
    let field_key = intern_field(&tbl, "tag").await;
    let mut ids = Vec::new();
    for i in 1u8..=5 {
        ids.push(spread_record_id(0x01, i));
    }
    ids.push(spread_record_id(0x80, 1));
    for (i, id) in ids.iter().enumerate() {
        insert_with_explicit_id(&mvcc, &field_key, *id, &format!("v{i}")).await;
    }
    mvcc.drain_to_history().await.unwrap();
    tbl.counter().set(6).await.unwrap();
    (tbl, mvcc, ids, field_key)
}

/// Record-ID spread across ALL THREE families on distinct-value rows: each
/// family is built serially, dropped, and rebuilt through the forced
/// parallel chunked branch on the SAME table; observed index content must be
/// identical to serial and match ground truth.
#[tokio::test]
#[serial_test::serial]
async fn spread_record_ids_all_families_parallel_matches_serial() {
    let values: Vec<String> = (0..6).map(|i| format!("v{i}")).collect();
    let refs: Vec<&str> = values.iter().map(String::as_str).collect();

    // ── regular ──
    {
        let (tbl, _mvcc, ids, _field) = make_spread_id_table().await;
        let truth = regular_ground_truth(&refs, &ids);
        TEST_FORCE_PARALLEL_BACKFILL.store(false, Relaxed);
        TEST_SPLIT_OVER_CALLS.store(0, Relaxed);
        tbl.create_index("tag_idx", &["tag"]).await.unwrap();
        let serial = observe_regular(&tbl, "tag_idx", &refs).await;
        assert_eq!(
            TEST_SPLIT_OVER_CALLS.load(Relaxed),
            0,
            "serial build must not route through split_over"
        );
        assert_eq!(&serial, &truth, "serial postings vs truth (spread ids)");
        let tag_idx_id = interned_id(&tbl, "tag_idx").await;
        let serial_flags = regular_family_flags(&tbl, tag_idx_id).await;

        tbl.drop_index("tag_idx", None).await.unwrap();
        TEST_SPLIT_OVER_CALLS.store(0, Relaxed);
        TEST_FORCE_PARALLEL_BACKFILL.store(true, Relaxed);
        tbl.create_index("tag_idx", &["tag"]).await.unwrap();
        TEST_FORCE_PARALLEL_BACKFILL.store(false, Relaxed);
        assert!(
            TEST_SPLIT_OVER_CALLS.load(Relaxed) >= 1,
            "rebuild must run the parallel chunked branch (multi-chunk: estimate 6)"
        );
        let parallel = observe_regular(&tbl, "tag_idx", &refs).await;
        assert_eq!(
            parallel, serial,
            "spread-id parallel postings must be IDENTICAL to serial"
        );
        assert_eq!(parallel, truth, "spread-id parallel postings vs truth");
        assert_flags_equivalent(
            serial_flags,
            regular_family_flags(&tbl, tag_idx_id).await,
            "spread_ids/regular",
        );
    }

    // ── unique (distinct values → duplicate-free; ids still spread) ──
    {
        let (tbl, _mvcc, ids, _field) = make_spread_id_table().await;
        let mut truth: BTreeMap<String, Option<RecordId>> = BTreeMap::new();
        for (v, rid) in refs.iter().zip(ids.iter()) {
            truth.insert((*v).to_string(), Some(*rid));
        }
        TEST_FORCE_PARALLEL_BACKFILL.store(false, Relaxed);
        tbl.create_unique_index("tag_uniq", &["tag"]).await.unwrap();
        let serial = observe_unique(&tbl, "tag_uniq", &refs).await;
        assert_eq!(
            &serial, &truth,
            "serial unique lookups vs truth (spread ids)"
        );

        let uniq_id = interned_id(&tbl, "tag_uniq").await;
        let serial_flags = unique_family_flags(&tbl, uniq_id).await;

        tbl.drop_unique_index("tag_uniq", None).await.unwrap();
        TEST_SPLIT_OVER_CALLS.store(0, Relaxed);
        TEST_FORCE_PARALLEL_BACKFILL.store(true, Relaxed);
        tbl.create_unique_index("tag_uniq", &["tag"]).await.unwrap();
        TEST_FORCE_PARALLEL_BACKFILL.store(false, Relaxed);
        assert!(
            TEST_SPLIT_OVER_CALLS.load(Relaxed) >= 1,
            "rebuild must run the parallel chunked branch (multi-chunk: estimate 6)"
        );
        let parallel = observe_unique(&tbl, "tag_uniq", &refs).await;
        assert_eq!(
            parallel, serial,
            "spread-id parallel unique lookups must be IDENTICAL to serial"
        );
        assert_eq!(
            parallel, truth,
            "spread-id parallel unique lookups vs truth"
        );
        assert_flags_equivalent(
            serial_flags,
            unique_family_flags(&tbl, uniq_id).await,
            "spread_ids/unique",
        );
    }

    // ── sorted ──
    {
        let (tbl, mvcc, ids, _field) = make_spread_id_table().await;
        // Sorted `ready_at_version` validity floor: the last row commit
        // version captured AFTER the fixture drained (no MVCC writes happen
        // inside a build, so it cannot advance past this in either branch).
        let last_commit = mvcc.current_committed_version();
        let truth = sorted_ground_truth(&refs, &ids);
        TEST_FORCE_PARALLEL_BACKFILL.store(false, Relaxed);
        tbl.create_sorted_index_with_include("tag_sorted", &["tag"], Vec::new())
            .await
            .unwrap();
        let serial = observe_sorted(&tbl, "tag_sorted").await;
        assert_eq!(serial.0, truth, "serial ordered scan vs truth (spread ids)");
        let sorted_id = interned_id(&tbl, "tag_sorted").await;
        let serial_flags = sorted_family_flags(&tbl, sorted_id).await;
        assert_sorted_ready_at_valid(
            sorted_ready_at(&tbl, sorted_id).await,
            last_commit,
            "spread_ids/serial",
        )
        .await;

        tbl.drop_sorted_index("tag_sorted", None).await.unwrap();
        TEST_SPLIT_OVER_CALLS.store(0, Relaxed);
        TEST_FORCE_PARALLEL_BACKFILL.store(true, Relaxed);
        tbl.create_sorted_index_with_include("tag_sorted", &["tag"], Vec::new())
            .await
            .unwrap();
        TEST_FORCE_PARALLEL_BACKFILL.store(false, Relaxed);
        assert!(
            TEST_SPLIT_OVER_CALLS.load(Relaxed) >= 1,
            "rebuild must run the parallel chunked branch (multi-chunk: estimate 6)"
        );
        let parallel = observe_sorted(&tbl, "tag_sorted").await;
        assert_eq!(
            parallel, serial,
            "spread-id parallel ORDERED results must be IDENTICAL to serial"
        );
        assert_eq!(
            parallel.0, truth,
            "spread-id parallel ordered scan vs truth"
        );
        assert_sorted_ready_at_valid(
            sorted_ready_at(&tbl, sorted_id).await,
            last_commit,
            "spread_ids/parallel",
        )
        .await;
        assert_flags_equivalent(
            serial_flags,
            sorted_family_flags(&tbl, sorted_id).await,
            "spread_ids/sorted",
        );
    }
}
