//! Authorization-time repo dictionary snapshot reader tests
//! (field-id-dictionary-delivery §5; lane 2 / task #2333).
//!
//! Exercises `DictionarySnapshotService` directly against a real in-memory
//! `ShamirDb` (same harness style as
//! `crate::engine::db_handler::tests::misc::p1064_ddl_op_status_acl_tests`):
//! alice owns db `app` with repo `main`; bob is an unrelated non-owner.
//! Proves: (1) an authorized repo yields one snapshot carrying the
//! admission-bound incarnation, the contiguous watermark and id-sorted
//! entries; (2) unauthorized repos are skipped with no existence leak;
//! (3) an empty dictionary is `complete=true, W=0`; (4) budget overflow
//! degrades to `complete=false` with `Inc`/`W` still accurate (never
//! truncate-and-claim); (5) a mid-session chmod grant is learned only at
//! the NEXT `snapshots_for` call — the service is stateless, nothing is
//! pushed.

use std::sync::Arc;
use std::time::Duration;

use shamir_db::access::{principal64, Actor};
use shamir_db::engine::repo::{BoxRepoFactory, RepoConfig};
use shamir_db::ShamirDb;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl;
use shamir_query_types::admin::ResourceRef;
use shamir_transport_tcp::MAX_FRAME_SIZE_DEFAULT;

use crate::db_handler::DictionarySnapshotService;

/// Generous per-call bound (hang detector; slow Windows runner).
const CALL_TIMEOUT: Duration = Duration::from_secs(120);

/// The transport post-auth frame cap (the budget the server passes at auth).
const LARGE_BUDGET: usize = MAX_FRAME_SIZE_DEFAULT;

fn alice() -> Actor {
    Actor::User(principal64([0xAB; 16]))
}

fn bob() -> Actor {
    Actor::User(principal64([0xCD; 16]))
}

/// In-memory `ShamirDb` with db `app` owned by alice and repo `main`.
async fn fixture() -> Arc<ShamirDb> {
    let shamir = tokio::time::timeout(CALL_TIMEOUT, ShamirDb::init_memory())
        .await
        .expect("init must complete within the 120s bound")
        .expect("init shamir");
    tokio::time::timeout(CALL_TIMEOUT, shamir.create_db_as("app", alice()))
        .await
        .expect("create_db must complete within the 120s bound")
        .expect("create_db");
    let cfg = RepoConfig::new("main", BoxRepoFactory::in_memory());
    tokio::time::timeout(CALL_TIMEOUT, shamir.add_repo_as("app", cfg, alice()))
        .await
        .expect("add repo must complete within the 120s bound")
        .expect("add repo");
    Arc::new(shamir)
}

/// Intern `names` into `app.main`'s live interner (idempotent admin path);
/// returns the admission-bound dictionary fence's incarnation.
async fn intern(shamir: &ShamirDb, names: &[&str]) -> [u8; 16] {
    let repo = shamir
        .get_db("app")
        .expect("db exists")
        .get_repo("main")
        .expect("repo exists");
    let permit = repo.write_domain().admit().await.expect("admit");
    let fence = repo
        .dictionary_incarnation_admitted(&permit)
        .await
        .expect("fence");
    let mgr = repo.repo_interner().await.expect("interner manager");
    let interner = mgr.get().await.expect("interner");
    for name in names {
        let _ = interner.touch_ind(*name);
    }
    drop(mgr);
    fence.incarnation
}

/// Read-only snapshots for `actor` under `budget`.
async fn snapshots(
    shamir: &Arc<ShamirDb>,
    actor: &Actor,
    budget: usize,
) -> Vec<shamir_connect::common::wire::RepoDictionarySnapshot> {
    let service = DictionarySnapshotService::new(Arc::clone(shamir));
    tokio::time::timeout(CALL_TIMEOUT, service.snapshots_for(actor, budget))
        .await
        .expect("snapshots_for must complete within the 120s bound")
}

/// #2333 / §5: an authorized repo produces exactly one snapshot whose
/// incarnation is the admitted fence value, whose watermark is the
/// contiguous entry count (2), and whose entries are id-ascending and
/// carry the interned names.
#[tokio::test]
async fn authorized_repo_snapshot_carries_incarnation_watermark_and_sorted_entries() {
    let shamir = fixture().await;
    let inc = intern(&shamir, &["alpha", "beta"]).await;
    assert_ne!(inc, [0u8; 16], "incarnation must be nonzero");

    let out = snapshots(&shamir, &alice(), LARGE_BUDGET).await;
    assert_eq!(out.len(), 1, "exactly one authorized repo snapshot");
    let snap = &out[0];
    assert_eq!(snap.database, "app");
    assert_eq!(snap.repo, "main");
    assert!(snap.complete);
    assert_eq!(snap.watermark, 2);
    assert_eq!(snap.incarnation, inc);
    assert_eq!(snap.entries.len(), 2);
    let ids: Vec<u64> = snap.entries.iter().map(|(id, _)| *id).collect();
    let mut sorted = ids.clone();
    sorted.sort_unstable();
    assert_eq!(ids, sorted, "entries must be id-ascending");
    let names: Vec<&str> = snap.entries.iter().map(|(_, n)| n.as_str()).collect();
    assert!(names.contains(&"alpha"));
    assert!(names.contains(&"beta"));
}

/// #2333 ACL semantics: bob reads NOTHING (both repos unauthorized), so
/// the snapshot set is EMPTY — the reply must not leak the existence of
/// `main` (readable by alice) nor of the second repo `closed`.
#[tokio::test]
async fn unauthorized_repo_is_absent_with_no_existence_leak() {
    let shamir = fixture().await;
    let cfg = RepoConfig::new("closed", BoxRepoFactory::in_memory());
    tokio::time::timeout(CALL_TIMEOUT, shamir.add_repo_as("app", cfg, alice()))
        .await
        .expect("add repo must complete within the 120s bound")
        .expect("add closed repo");
    let _ = intern(&shamir, &["secret"]).await;

    let out = snapshots(&shamir, &bob(), LARGE_BUDGET).await;
    assert!(
        out.is_empty(),
        "bob owns nothing: no snapshot may be emitted for ANY repo (no existence leak)"
    );
}

/// §5 degenerate case: a repo whose dictionary is empty still emits a
/// snapshot, marked `complete=true` with watermark 0 and no entries, and
/// the incarnation equals the admitted fence (nonzero).
#[tokio::test]
async fn empty_dictionary_is_complete_true_with_zero_watermark() {
    let shamir = fixture().await;
    let inc = intern(&shamir, &[]).await;
    assert_ne!(
        inc, [0u8; 16],
        "incarnation must be nonzero even when empty"
    );

    let out = snapshots(&shamir, &alice(), LARGE_BUDGET).await;
    assert_eq!(out.len(), 1);
    let snap = &out[0];
    assert!(snap.complete);
    assert_eq!(snap.watermark, 0);
    assert!(snap.entries.is_empty());
    assert_eq!(snap.incarnation, inc);
}

/// §1 budget rule: when the reply budget cannot hold the entry list the
/// snapshot degrades to `complete=false, entries=[]` while `Inc` and `W`
/// stay ACCURATE (never truncate-and-claim completeness); with the real
/// frame budget the same repo is `complete=true`.
#[tokio::test]
async fn budget_overflow_sets_complete_false_and_keeps_inc_accurate() {
    let shamir = fixture().await;
    let inc = intern(&shamir, &["alpha", "beta"]).await;

    let tiny = snapshots(&shamir, &alice(), 8).await;
    assert_eq!(tiny.len(), 1);
    assert!(
        !tiny[0].complete,
        "tiny budget must mark the snapshot incomplete"
    );
    assert!(
        tiny[0].entries.is_empty(),
        "incomplete snapshot omits entries"
    );
    assert_eq!(tiny[0].incarnation, inc, "Inc stays accurate");
    assert_eq!(tiny[0].watermark, 2, "W stays accurate");

    let large = snapshots(&shamir, &alice(), LARGE_BUDGET).await;
    assert_eq!(large.len(), 1);
    assert!(large[0].complete, "real budget carries the full entry list");
    assert_eq!(large[0].entries.len(), 2);
}

/// §5 statelessness: a mid-session chmod grant on the store is NOT pushed
/// to bob — bob's snapshot set is empty before the grant and only gains
/// `app.main` when `snapshots_for` is called AGAIN after the grant (fresh
/// recomputation at authorization time, no server push).
#[tokio::test]
async fn mid_session_grant_is_not_pushed_until_next_snapshot_call() {
    let shamir = fixture().await;
    let _ = intern(&shamir, &["alpha", "beta"]).await;

    let before = snapshots(&shamir, &bob(), LARGE_BUDGET).await;
    assert!(
        before.is_empty(),
        "default store mode 0o751 denies Read to bob"
    );

    // POSIX traversal: reading `app.main` requires Execute on every
    // ancestor (`authorize_access`'s traversal check), and `create_db_as`
    // creates the database with Strategy-A private meta (0o700, no
    // Other-Execute). Open the traverse bit for Other on the database first
    // (no read bit: bob still cannot list `app`), then grant bob (mode
    // other) the Read bit on the app.main STORE, both executed as System —
    // the same batch-chmod mechanism as the p1064 fixture.
    let mut batch = Batch::new();
    batch.chmod(
        "database",
        ddl::chmod(
            ResourceRef::Database {
                database: "app".into(),
            },
            0o701,
        )
        .hmac("dict-snapshot-grant-traverse")
        .build()
        .expect("build chmod database"),
    );
    batch.chmod(
        "store",
        ddl::chmod(
            ResourceRef::Store {
                store: ["app".into(), "main".into()],
            },
            0o755,
        )
        .hmac("dict-snapshot-grant")
        .build()
        .expect("build chmod store"),
    );
    tokio::time::timeout(
        CALL_TIMEOUT,
        shamir.execute_as(Actor::System, "app", &batch.build()),
    )
    .await
    .expect("admin chmod must complete within the 120s bound")
    .expect("admin chmod must succeed");

    let after = snapshots(&shamir, &bob(), LARGE_BUDGET).await;
    assert_eq!(after.len(), 1, "fresh call after the grant sees app.main");
    assert_eq!(after[0].database, "app");
    assert_eq!(after[0].repo, "main");
    assert!(after[0].complete);
}
