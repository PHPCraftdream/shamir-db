//! #2196 — REAL (end-to-end) race coverage for the implicit get-or-create
//! retry closure, driven through `execute_batch` against a live in-memory
//! repo with REAL unique indexes.
//!
//! Unlike the synthetic decision-table tests in
//! `runner/query_runner/unique_retry_tests.rs` (which drive
//! `retry_on_unique_violation` directly), every test here spawns CONCURRENT
//! writer tasks (synchronized with a `tokio::sync::Barrier`, never sleeps)
//! that each run a full `begin → stage → commit` implicit batch tx through
//! the production write arms:
//!
//! - N concurrent INSERT `on_conflict select` writers of the SAME target key
//!   must ALL succeed (losers retry against the committed owner) with exactly
//!   ONE surviving row;
//! - N concurrent upsert (`SetOp`) writers of the same NEW key must all
//!   succeed with one row; same for an EXISTING key;
//! - concurrent writers of DIFFERENT keys must never falsely conflict;
//! - a race lost on a DIFFERENT unique index than the op's own
//!   `on_conflict` target must surface `unique_violation` (never retried
//!   into a false success, never swallowed);
//! - two INTERACTIVE (explicit) transactions inserting the same unique key:
//!   the first commit wins, the second commit fails with a real
//!   `CommitError::UniqueViolation` — explicit txs are NEVER retried by
//!   design (`retry_on_unique_violation` scope doc, item 2).

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use shamir_query_builder::batch::Batch;
use shamir_query_builder::write;
use shamir_query_builder::write::doc;
use shamir_query_types::batch::{BatchError, BatchRequest, BatchResponse};
use shamir_query_types::read::QueryRecord;
use shamir_query_types::write::InsertedRecord;
use shamir_test_diag::FlakeGuard;
use shamir_types::access::Actor;

use crate::query::batch::runner::query_runner::retry_on_unique_violation;
use crate::query::batch::{
    commit_interactive_tx, execute_batch_unchecked as execute_batch,
    execute_in_open_tx_unchecked as execute_in_open_tx, open_interactive_tx,
};
use crate::repo::repo_types::BoxRepoFactory;
use crate::repo::RepoInstance;
use crate::table::TableConfig;
use crate::tx::CommitError;

use super::super::common::TxTestResolver;

// ─────────────────────────────────────────────────────────────────────────────
// #2196 SYNTHETIC DECISION TABLE (moved from
// `runner/query_runner/unique_retry_tests.rs`)
//
// These tests drive `retry_on_unique_violation` directly with synthetic
// attempts (no repo, no tx): they pin down the retry DECISION TABLE that the
// implicit INSERT `on_conflict select` arm and the implicit upsert (`SetOp`)
// arm rely on —
//
// - a commit `UniqueViolation` whose exact key bytes equal one of the op's
//   own target keys IS retried (full begin→stage→commit re-run in
//   production), at most 3 full attempts;
// - a violation on a DIFFERENT unique index (different key bytes) is NEVER
//   retried — one attempt, error unchanged;
// - a failure with no key (stage-time validation error, any non-unique
//   commit error) is NEVER retried;
// - an op with no derivable target keys (empty set — e.g. a plain insert
//   without `on_conflict`) degenerates to the single-attempt behavior;
// - once the budget is exhausted the LAST error surfaces unchanged.

/// 16-byte stand-in for the exact `CommitError::UniqueViolation { key }`
/// bytes the commit pipeline reports; byte identity is all the retry
/// decision uses.
fn synth_key(seed: u8) -> bytes::Bytes {
    bytes::Bytes::from(vec![seed; 16])
}

fn synth_query_err(tag: &str) -> BatchError {
    BatchError::QueryError {
        alias: "arm".to_string(),
        message: tag.to_string(),
        code: Some("unique_violation".to_string()),
    }
}

/// Build an attempt closure: fails with `Err((error, key))` for the first
/// `failures` calls, then succeeds on the NEXT call. Counts every
/// invocation.
fn synth_failing_then_ok(
    counter: Rc<Cell<usize>>,
    failures: usize,
    error: BatchError,
    key: Option<bytes::Bytes>,
) -> impl FnMut() -> std::pin::Pin<
    Box<dyn std::future::Future<Output = Result<&'static str, (BatchError, Option<bytes::Bytes>)>>>,
> {
    move || {
        let n = counter.get();
        counter.set(n + 1);
        let (failures, error, key) = (failures, error.clone(), key.clone());
        Box::pin(async move {
            if n < failures {
                Err((error, key))
            } else {
                Ok("committed")
            }
        })
    }
}

/// A violation on the op's OWN target key is retried: with `failures = 2`
/// the FIRST TWO attempts fail and the THIRD (full) attempt — which sees the
/// committed owner on its fresh snapshot — succeeds. Three invocations
/// total (two failures + one success), within the 3-attempt budget.
#[tokio::test]
async fn synth_retry_target_key_violation_until_owner_committed() {
    let counter = Rc::new(Cell::new(0));
    let targets = vec![synth_key(1)];
    let result = retry_on_unique_violation(
        &targets,
        synth_failing_then_ok(
            counter.clone(),
            2,
            synth_query_err("race"),
            Some(synth_key(1)),
        ),
    )
    .await;
    assert_eq!(result, Ok("committed"));
    assert_eq!(
        counter.get(),
        3,
        "two failing attempts, then the third full attempt commits"
    );
}

/// A `UniqueViolation` on a DIFFERENT unique index (different key bytes) is
/// never retried: one attempt, and the EXACT error surfaces unchanged.
#[tokio::test]
async fn synth_wrong_index_violation_is_not_retried() {
    let counter = Rc::new(Cell::new(0));
    let targets = vec![synth_key(1)];
    let result = retry_on_unique_violation(
        &targets,
        synth_failing_then_ok(
            counter.clone(),
            99,
            synth_query_err("other-index"),
            Some(synth_key(2)),
        ),
    )
    .await;
    assert_eq!(
        result,
        Err(synth_query_err("other-index")),
        "the foreign violation must surface unchanged"
    );
    assert_eq!(counter.get(), 1, "no retry for another index's violation");
}

/// A failure with NO key (stage-time validation, non-unique commit error,
/// cancellation) is never retried, even when targets are set; the EXACT
/// error surfaces unchanged.
#[tokio::test]
async fn synth_keyless_failure_is_not_retried() {
    let counter = Rc::new(Cell::new(0));
    let targets = vec![synth_key(1)];
    let result = retry_on_unique_violation(
        &targets,
        synth_failing_then_ok(counter.clone(), 99, synth_query_err("stage"), None),
    )
    .await;
    assert_eq!(result, Err(synth_query_err("stage")));
    assert_eq!(counter.get(), 1);
}

/// An op with no derivable target keys (empty set — e.g. a plain insert
/// without `on_conflict`, or a SetOp key not covered by a unique index)
/// degenerates to the single un-wrapped attempt: even a matching-looking
/// violation is not retried; the EXACT error surfaces unchanged.
#[tokio::test]
async fn synth_empty_targets_degenerate_to_single_attempt() {
    let counter = Rc::new(Cell::new(0));
    let targets: Vec<bytes::Bytes> = Vec::new();
    let result = retry_on_unique_violation(
        &targets,
        synth_failing_then_ok(
            counter.clone(),
            99,
            synth_query_err("race"),
            Some(synth_key(1)),
        ),
    )
    .await;
    assert_eq!(result, Err(synth_query_err("race")));
    assert_eq!(counter.get(), 1);
}

/// Budget exhaustion: a persistent target-key violation yields exactly 3
/// FULL attempts (the #2196 contract — at most 3 begin→stage→commit tries)
/// and the LAST error surfaces EXACTLY unchanged, never swallowed or
/// replaced.
#[tokio::test]
async fn synth_budget_is_three_full_attempts_then_last_error() {
    let counter = Rc::new(Cell::new(0));
    let targets = vec![synth_key(7)];
    let result = retry_on_unique_violation(
        &targets,
        synth_failing_then_ok(
            counter.clone(),
            usize::MAX,
            synth_query_err("persistent"),
            Some(synth_key(7)),
        ),
    )
    .await;
    assert_eq!(
        result,
        Err(synth_query_err("persistent")),
        "exhaustion surfaces the last target-key violation exactly"
    );
    assert_eq!(counter.get(), 3, "at most 3 full attempts, never more");
}

/// The retry decision is EXACT-BYTE, not prefix: a violation key that merely
/// shares a prefix with the target key is a different index's key and must
/// not trigger a retry; the EXACT error surfaces unchanged.
#[tokio::test]
async fn synth_retry_decision_is_exact_bytes_not_prefix() {
    let counter = Rc::new(Cell::new(0));
    let targets = vec![bytes::Bytes::from(vec![1u8, 2, 3, 4])];
    let result = retry_on_unique_violation(
        &targets,
        synth_failing_then_ok(
            counter.clone(),
            99,
            synth_query_err("prefix"),
            Some(bytes::Bytes::from(vec![1u8, 2, 3, 4, 5])),
        ),
    )
    .await;
    assert_eq!(result, Err(synth_query_err("prefix")));
    assert_eq!(counter.get(), 1);
}

/// Multiple target keys (one per record of a multi-record on_conflict
/// insert): a violation on ANY of the op's own target keys is retried.
#[tokio::test]
async fn synth_any_target_key_match_retries() {
    let counter = Rc::new(Cell::new(0));
    let targets = vec![synth_key(1), synth_key(2), synth_key(3)];
    let result = retry_on_unique_violation(
        &targets,
        synth_failing_then_ok(
            counter.clone(),
            2,
            synth_query_err("race"),
            Some(synth_key(2)),
        ),
    )
    .await;
    assert_eq!(result, Ok("committed"));
    assert_eq!(counter.get(), 3, "two failures + one successful attempt");
}

/// Repo with `table` and one unique index `by_key` over `unique_fields`.
async fn make_repo(table: &str, unique_fields: &[&str]) -> RepoInstance {
    let repo = RepoInstance::from_factory(
        "test".into(),
        BoxRepoFactory::in_memory(),
        vec![TableConfig::new(table)],
    )
    .await
    .unwrap();
    let tbl = repo.get_table(table).await.unwrap();
    tbl.create_unique_index("by_key", unique_fields)
        .await
        .unwrap();
    repo
}

/// INSERT `on_conflict select` over `key_field` with value `key`.
fn insert_on_conflict(table: &str, key_field: &str, key: &str) -> BatchRequest {
    let mut b = Batch::new();
    b.id(1);
    b.insert(
        "w",
        write::insert(table)
            .row(doc().set(key_field, key).unwrap())
            .on_conflict_select([key_field]),
    );
    b.build()
}

/// INSERT `on_conflict select` whose record also carries `other_field` —
/// used for the different-index race (conflict on the OTHER index only).
fn insert_on_conflict_with_extra(
    table: &str,
    key_field: &str,
    key: &str,
    other_field: &str,
    other_value: &str,
) -> BatchRequest {
    let mut b = Batch::new();
    b.id(1);
    b.insert(
        "w",
        write::insert(table)
            .row(
                doc()
                    .set(key_field, key)
                    .unwrap()
                    .set(other_field, other_value)
                    .unwrap(),
            )
            .on_conflict_select([key_field]),
    );
    b.build()
}

/// Plain INSERT (no `on_conflict`) — used for the interactive-tx test.
fn plain_insert(table: &str, key_field: &str, key: &str) -> BatchRequest {
    let mut b = Batch::new();
    b.id(1);
    b.insert(
        "w",
        write::insert(table).row(doc().set(key_field, key).unwrap()),
    );
    b.build()
}

/// Upsert (`SetOp`) keyed on `key_field = key`. The value document repeats
/// the key field so the committed record actually populates the unique
/// index (the upsert INSERT branch stores the value document verbatim).
fn upsert(table: &str, key_field: &str, key: &str, score: i64) -> BatchRequest {
    let mut b = Batch::new();
    b.id(1);
    b.upsert(
        "w",
        write::upsert(table)
            .key(doc().set(key_field, key).unwrap())
            .value(
                doc()
                    .set(key_field, key)
                    .unwrap()
                    .set("score", score)
                    .unwrap(),
            )
            .build()
            .unwrap(),
    );
    b.build()
}

/// Run every request CONCURRENTLY on its own task, released together by a
/// shared barrier (no sleeps), each against the same live repo.
async fn race(
    repo: RepoInstance,
    reqs: Vec<BatchRequest>,
) -> Vec<Result<BatchResponse, BatchError>> {
    let barrier = Arc::new(tokio::sync::Barrier::new(reqs.len()));
    let handles = reqs
        .into_iter()
        .map(|req| {
            let barrier = Arc::clone(&barrier);
            let repo = repo.clone();
            tokio::spawn(async move {
                barrier.wait().await;
                let resolver = TxTestResolver { repo };
                execute_batch(&req, &resolver, None, None, Actor::System, "test").await
            })
        })
        .collect::<Vec<_>>();
    let mut out = Vec::with_capacity(handles.len());
    for h in handles {
        out.push(h.await.unwrap());
    }
    out
}

/// Committed row count of `table`.
async fn row_count(repo: &RepoInstance, table: &str) -> u64 {
    repo.get_table(table)
        .await
        .unwrap()
        .counter()
        .get()
        .await
        .unwrap()
}

fn assert_all_ok(outs: &[Result<BatchResponse, BatchError>], what: &str) {
    for (i, out) in outs.iter().enumerate() {
        assert!(
            out.is_ok(),
            "{what}: writer #{i} must succeed (the get-or-create race closure must retry the \
             target-key loser), got: {out:?}"
        );
    }
}

/// Strongest existing observable for the same-key races: every successful
/// response must carry an `Inserted` record with a present
/// `InsertedRecord.id`, and ALL ids across ALL writers must equal the SAME
/// row id — the one surviving row, visible directly in the responses (not
/// only via the table counter).
fn assert_all_ids_equal_the_one_row(outs: &[Result<BatchResponse, BatchError>], what: &str) {
    let mut ids: Vec<[u8; 16]> = Vec::new();
    for (i, out) in outs.iter().enumerate() {
        let resp = match out {
            Ok(resp) => resp,
            other => panic!(
                "{what}: writer #{i} must succeed (the get-or-create race closure must retry \
                 the target-key loser), got {other:?}"
            ),
        };
        let res = resp
            .results
            .get("w")
            .unwrap_or_else(|| panic!("{what}: writer #{i} must return alias 'w'"));
        for rec in &res.records {
            match rec {
                QueryRecord::Inserted(InsertedRecord { id: Some(id), .. }) => ids.push(id.0),
                other => panic!(
                    "{what}: writer #{i} must return an Inserted record with id, got {other:?}"
                ),
            }
        }
    }
    assert!(!ids.is_empty(), "{what}: no returned row ids");
    let first = ids[0];
    assert!(
        ids.iter().all(|id| *id == first),
        "{what}: every writer must return the SAME row id, got {ids:?}"
    );
}

/// Two concurrent INSERT `on_conflict select` writers of the SAME key: the
/// loser of the commit race retries against the committed owner and BOTH
/// succeed with exactly ONE surviving row.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_insert_on_conflict_writers_same_key_settle_to_one_row() {
    let guard = FlakeGuard::with_watchdog(
        "two_insert_on_conflict_writers_same_key_settle_to_one_row",
        Duration::from_secs(30),
    );
    let repo = make_repo("users", &["name"]).await;
    guard.mark("repo-ready");
    let reqs = vec![
        insert_on_conflict("users", "name", "k"),
        insert_on_conflict("users", "name", "k"),
    ];
    let outs = race(repo.clone(), reqs).await;
    guard.mark("race-settled");
    assert_all_ids_equal_the_one_row(&outs, "same-key insert race");
    let count = row_count(&repo, "users").await;
    guard.note("row-count", format!("{count}"));
    assert_eq!(count, 1, "exactly one row survives");
}

/// Eight concurrent writers of the same target key: all succeed, one row.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn eight_insert_on_conflict_writers_same_key_settle_to_one_row() {
    let guard = FlakeGuard::with_watchdog(
        "eight_insert_on_conflict_writers_same_key_settle_to_one_row",
        Duration::from_secs(30),
    );
    let repo = make_repo("users", &["name"]).await;
    guard.mark("repo-ready");
    let reqs = (0..8)
        .map(|_| insert_on_conflict("users", "name", "k"))
        .collect::<Vec<_>>();
    let outs = race(repo.clone(), reqs).await;
    guard.mark("race-settled");
    assert_all_ids_equal_the_one_row(&outs, "8-writer insert race");
    let count = row_count(&repo, "users").await;
    guard.note("row-count", format!("{count}"));
    assert_eq!(count, 1);
}

/// Concurrent writers of DIFFERENT keys must never falsely conflict: both
/// commit, two rows.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn insert_on_conflict_different_keys_commit_independently() {
    let guard = FlakeGuard::with_watchdog(
        "insert_on_conflict_different_keys_commit_independently",
        Duration::from_secs(30),
    );
    let repo = make_repo("users", &["name"]).await;
    guard.mark("repo-ready");
    let reqs = vec![
        insert_on_conflict("users", "name", "a"),
        insert_on_conflict("users", "name", "b"),
    ];
    let outs = race(repo.clone(), reqs).await;
    guard.mark("race-settled");
    assert_all_ok(&outs, "different-key insert race");
    let count = row_count(&repo, "users").await;
    guard.note("row-count", format!("{count}"));
    assert_eq!(count, 2);
}

/// Repeated rounds of the two-writer same-key race (fresh key per round):
/// every round settles to exactly one additional row — the closure keeps
/// resolving the race under repetition, not just on a lucky first try.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn repeated_two_writer_same_key_races_settle_every_round() {
    let guard = FlakeGuard::with_watchdog(
        "repeated_two_writer_same_key_races_settle_every_round",
        Duration::from_secs(30),
    );
    let repo = make_repo("users", &["name"]).await;
    for round in 0..10 {
        let key = format!("k{round}");
        guard.mark(format!("round-{round}-start"));
        let reqs = vec![
            insert_on_conflict("users", "name", &key),
            insert_on_conflict("users", "name", &key),
        ];
        let outs = race(repo.clone(), reqs).await;
        guard.mark(format!("round-{round}-settled"));
        assert_all_ok(&outs, &format!("round {round}"));
        let count = row_count(&repo, "users").await;
        guard.note(format!("round-{round}-row-count"), format!("{count}"));
        assert_eq!(
            count,
            (round + 1) as u64,
            "round {round} must add exactly one row"
        );
    }
}

/// Two concurrent upserts of the same NEW key: both take the insert branch
/// on their initial probe, the loser retries and merges instead — one row.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_upsert_writers_same_new_key_settle_to_one_row() {
    let guard = FlakeGuard::with_watchdog(
        "two_upsert_writers_same_new_key_settle_to_one_row",
        Duration::from_secs(30),
    );
    let repo = make_repo("users", &["name"]).await;
    guard.mark("repo-ready");
    let reqs = vec![
        upsert("users", "name", "k", 1),
        upsert("users", "name", "k", 2),
    ];
    let outs = race(repo.clone(), reqs).await;
    guard.mark("race-settled");
    assert_all_ids_equal_the_one_row(&outs, "upsert new-key race");
    let count = row_count(&repo, "users").await;
    guard.note("row-count", format!("{count}"));
    assert_eq!(count, 1);
}

/// Eight concurrent upserts of the same NEW key: one row.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn eight_upsert_writers_same_new_key_settle_to_one_row() {
    let guard = FlakeGuard::with_watchdog(
        "eight_upsert_writers_same_new_key_settle_to_one_row",
        Duration::from_secs(30),
    );
    let repo = make_repo("users", &["name"]).await;
    guard.mark("repo-ready");
    let reqs = (0..8)
        .map(|i| upsert("users", "name", "k", i))
        .collect::<Vec<_>>();
    let outs = race(repo.clone(), reqs).await;
    guard.mark("race-settled");
    assert_all_ids_equal_the_one_row(&outs, "8-writer upsert race");
    let count = row_count(&repo, "users").await;
    guard.note("row-count", format!("{count}"));
    assert_eq!(count, 1);
}

/// Concurrent upserts of DIFFERENT keys must never falsely conflict.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn upsert_different_keys_commit_independently() {
    let guard = FlakeGuard::with_watchdog(
        "upsert_different_keys_commit_independently",
        Duration::from_secs(30),
    );
    let repo = make_repo("users", &["name"]).await;
    guard.mark("repo-ready");
    let reqs = vec![
        upsert("users", "name", "a", 1),
        upsert("users", "name", "b", 2),
    ];
    let outs = race(repo.clone(), reqs).await;
    guard.mark("race-settled");
    assert_all_ok(&outs, "different-key upsert race");
    let count = row_count(&repo, "users").await;
    guard.note("row-count", format!("{count}"));
    assert_eq!(count, 2);
}

/// Concurrent upserts of an already-EXISTING key: both find the row (merge
/// branch) — no violation path at all, one row preserved.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn upsert_existing_key_race_preserves_single_row() {
    let guard = FlakeGuard::with_watchdog(
        "upsert_existing_key_race_preserves_single_row",
        Duration::from_secs(30),
    );
    let repo = make_repo("users", &["name"]).await;
    let seed = upsert("users", "name", "k", 0);
    execute_batch(
        &seed,
        &TxTestResolver { repo: repo.clone() },
        None,
        None,
        Actor::System,
        "test",
    )
    .await
    .unwrap();
    guard.mark("seed-committed");
    let reqs = vec![
        upsert("users", "name", "k", 1),
        upsert("users", "name", "k", 2),
    ];
    let outs = race(repo.clone(), reqs).await;
    guard.mark("race-settled");
    assert_all_ids_equal_the_one_row(&outs, "upsert existing-key race");
    let count = row_count(&repo, "users").await;
    guard.note("row-count", format!("{count}"));
    assert_eq!(count, 1);
}

/// Mixed get-or-create traffic: an INSERT `on_conflict select` and an upsert
/// racing for the SAME key must both succeed with one row — the closure's
/// exact-byte target keys line up across both arms (insert target doc vs
/// SetOp key doc).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn insert_on_conflict_and_upsert_same_key_race_settle_to_one_row() {
    let guard = FlakeGuard::with_watchdog(
        "insert_on_conflict_and_upsert_same_key_race_settle_to_one_row",
        Duration::from_secs(30),
    );
    let repo = make_repo("users", &["name"]).await;
    guard.mark("repo-ready");
    let reqs = vec![
        insert_on_conflict("users", "name", "k"),
        upsert("users", "name", "k", 1),
    ];
    let outs = race(repo.clone(), reqs).await;
    guard.mark("race-settled");
    assert_all_ids_equal_the_one_row(&outs, "mixed insert/upsert race");
    let count = row_count(&repo, "users").await;
    guard.note("row-count", format!("{count}"));
    assert_eq!(count, 1);
}

/// DIFFERENT-INDEX NON-RETRY (real path): two unique indexes (`by_key` on
/// `name`, plus a second one on `email`). Both writers target `name` via
/// `on_conflict select`, but they collide on the EMAIL index. The loser's
/// violation key belongs to a DIFFERENT unique index than its own target,
/// so the closure must NOT retry it into anything else: exactly one writer
/// commits, the other surfaces `unique_violation`, one row total.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn race_on_other_unique_index_surfaces_unique_violation_unretried() {
    let guard = FlakeGuard::with_watchdog(
        "race_on_other_unique_index_surfaces_unique_violation_unretried",
        Duration::from_secs(30),
    );
    let repo = make_repo("users", &["name"]).await;
    repo.get_table("users")
        .await
        .unwrap()
        .create_unique_index("by_email", &["email"])
        .await
        .unwrap();
    guard.mark("indexes-ready");

    let reqs = vec![
        insert_on_conflict_with_extra("users", "name", "a", "email", "shared@x"),
        insert_on_conflict_with_extra("users", "name", "b", "email", "shared@x"),
    ];
    let outs = race(repo.clone(), reqs).await;

    let oks = outs.iter().filter(|o| o.is_ok()).count();
    assert_eq!(oks, 1, "exactly one writer must win, got {outs:?}");
    let errs = outs.iter().filter_map(|o| o.as_ref().err());
    for err in errs {
        match err {
            BatchError::QueryError { code, .. } => {
                assert_eq!(
                    code.as_deref(),
                    Some("unique_violation"),
                    "the foreign-index violation must surface coded, got {err:?}"
                );
            }
            other => panic!("expected coded unique_violation, got {other:?}"),
        }
    }
    assert_eq!(row_count(&repo, "users").await, 1);
}

/// on_conflict INSERTs for the same unique key; both stage without returning
/// unique violation, the first commit wins, and the second commit fails with
/// the raw `CommitError::UniqueViolation` — no closure wraps the interactive
/// commit (scope doc item 2), so the client sees the raw abort.
#[tokio::test]
async fn explicit_txs_same_unique_key_second_commit_aborts() {
    let repo = make_repo("users", &["name"]).await;
    let resolver = TxTestResolver { repo: repo.clone() };

    let (mut tx1, _guard1) = open_interactive_tx(&repo.core, shamir_tx::IsolationLevel::Snapshot)
        .await
        .unwrap();
    let (mut tx2, _guard2) = open_interactive_tx(&repo.core, shamir_tx::IsolationLevel::Snapshot)
        .await
        .unwrap();

    execute_in_open_tx(
        &insert_on_conflict("users", "name", "k"),
        &resolver,
        None,
        None,
        &Actor::System,
        "test",
        &mut tx1,
    )
    .await
    .unwrap();
    execute_in_open_tx(
        &insert_on_conflict("users", "name", "k"),
        &resolver,
        None,
        None,
        &Actor::System,
        "test",
        &mut tx2,
    )
    .await
    .unwrap();

    commit_interactive_tx(&repo.core, tx1).await.unwrap();
    let second = commit_interactive_tx(&repo.core, tx2).await;
    match second {
        Err(CommitError::UniqueViolation { .. }) => {
            // Expected: the interactive commit is never retried; the raw
            // unique-violation abort reaches the client.
        }
        other => panic!("second explicit commit must abort with UniqueViolation, got {other:?}"),
    }
    assert_eq!(row_count(&repo, "users").await, 1);
}
