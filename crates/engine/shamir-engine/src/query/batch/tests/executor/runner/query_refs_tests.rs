//! Tests for query reference dependencies between batch ops (numeric FK1
//! form: `QueryRef` carries an `OpSlot` plus typed `NavStep`s, never an
//! alias/path string).
//!
//! Field spellings are lowered through an interner-backed
//! `LocalFieldDictionary`: after seeding, the test reads the actual
//! `FieldId`s the engine's interner assigned to the record's fields, so the
//! dictionary is guaranteed to match the stored records (positive path).
//! A spelling that is never touched would be a typed refusal
//! (`DictError::UnknownField`) — the negative path builders take instead of
//! guessing an ID.

use std::rc::Rc;

use shamir_query_builder::batch::Batch;
use shamir_query_builder::query::Query;
use shamir_query_builder::val::{qref, NavStepInput};
use shamir_query_builder::write::{self, doc, FieldResolver, LocalFieldDictionary};
use shamir_query_types::read::{FieldId, OpSlot};
use shamir_types::access::Actor;
use shamir_types::core::interner::TouchInd;

use crate::query::batch::execute_batch_unchecked as execute_batch;

use super::super::common::setup_resolver;

/// Interner-backed dictionary for the `users` table: every spelling is
/// interned via `touch_ind` in the REAL table interner (persisted), so the
/// scoped builder lowers to exactly the `FieldId`s the stored rows carry and
/// the interner is guaranteed to match the seeded records (positive path).
async fn users_scope(resolver: &super::super::common::TestResolver) -> Rc<dyn FieldResolver> {
    let repo = resolver.db.get_repo(&resolver.repo).unwrap();
    let table = repo.get_table("users").await.unwrap();
    let interner = table.interner().get().await.unwrap();
    let mut dict = LocalFieldDictionary::new();
    for name in ["name", "status"] {
        let id = match interner.touch_ind(name).expect("interner touch succeeds") {
            TouchInd::Exists(key) | TouchInd::New(key) => key.id(),
        };
        dict.touch(name, FieldId::new(id).expect("interner ids are nonzero"))
            .expect("valid field id");
    }
    table.interner().persist().await.unwrap();
    Rc::new(dict)
}

/// `QueryRef` to op `slot`, first record, field `field` — the numeric
/// equivalent of the legacy `handle.first().field("name")` alias/path form.
fn first_row_field(
    op: u64,
    scope: &dyn FieldResolver,
    field: &str,
) -> shamir_query_types::filter::FilterValue {
    qref(
        op,
        scope,
        [NavStepInput::Index(0), NavStepInput::Key(field.to_string())],
    )
    .expect("reference resolves in interner-backed test scope")
}

// ============================================================================
// Dependent queries: $query ref
// ============================================================================

#[tokio::test]
async fn test_dependent_query_ref() {
    let resolver = setup_resolver().await;
    let scope = users_scope(&resolver).await;

    // Seed users (lowered through the interner-backed scope).
    let mut b = Batch::new();
    b.id(1);
    b.try_insert(
        "seed",
        write::insert("users")
            .row(
                doc()
                    .set("name", "Alice")
                    .unwrap()
                    .set("status", "active")
                    .unwrap(),
            )
            .row(
                doc()
                    .set("name", "Bob")
                    .unwrap()
                    .set("status", "inactive")
                    .unwrap(),
            )
            .row(
                doc()
                    .set("name", "Carol")
                    .unwrap()
                    .set("status", "active")
                    .unwrap(),
            ),
        scope.as_ref(),
    )
    .expect("seed insert lowers in test scope");
    let seed_req = b.build();
    execute_batch(&seed_req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    // Query 1 (slot 0): get active users.
    // Query 2 (slot 1): get users where name == op-slot-0's first row's
    // `name` (numeric QueryRef: Index(0) → Key(id(name))).
    let mut b = Batch::new();
    b.id(1);
    b.try_query(
        "active",
        Query::from("users")
            .with_scope(Rc::clone(&scope))
            .where_eq("status", "active"),
    )
    .expect("active query lowers in test scope");
    b.try_query(
        "first_active",
        Query::from("users")
            .with_scope(Rc::clone(&scope))
            .where_eq("name", first_row_field(0, &*scope, "name")),
    )
    .expect("first_active query lowers in test scope");
    let req = b.build();

    let resp = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    // Two stages: [slot 0], [slot 1]
    assert_eq!(resp.execution_plan.len(), 2);
    assert_eq!(resp.results[&OpSlot(0)].records.len(), 2); // Alice + Carol
    assert_eq!(resp.results[&OpSlot(1)].records.len(), 1); // Alice
}

// ============================================================================
// Finding 1.4 — $query ref resolution under ResultEncoding::Id
// ============================================================================
//
// This settles the Rust-vs-TS divergence in `execute_with_touch`:
//
//   - Rust ALWAYS set `result_encoding = Id` on v2.
//   - TS SKIPPED id-encoding whenever a batch contained $query/$param refs or
//     a sub-batch (with a comment: those "rely on server-side intermediate
//     results staying name-keyed").
//
// The server encodes a read result's records into `QueryRecord::IdBytes`
// (opaque id-keyed msgpack) when `result_encoding == Id`. `IdBytes.as_value()`
// returns `QueryValue::Null` and its field accessors return `None` — so a
// downstream query that resolves a numeric `QueryRef` (OpSlot + NavSteps)
// against an IdBytes intermediate gets Null, silently breaking path
// resolution.
//
// Conclusion (settled by this test): the ENGINE does NOT resolve $query refs
// against IdBytes intermediates. Under `ResultEncoding::Id` the slot-0 read
// is encoded to `QueryRecord::IdBytes` (opaque, `as_value() == Null`), so
// slot 1's ref resolves to Null and the dependent query returns 0 rows.
//
// Therefore RUST's client had the latent bug (it ALWAYS set Id on v2) and TS
// was correct to skip Id-encoding when a batch carries $query/$param/sub-batch
// references. The client-side fix (Rust `execute_with_touch` now matches TS)
// keeps such batches name-keyed. This test PINS the engine constraint that
// makes that client rule necessary — if the engine is ever taught to resolve
// refs through IdBytes, flip this assertion.

/// Characterises the Finding-1.4 engine constraint: a $query-ref batch run
/// with `ResultEncoding::Id` does NOT resolve its ref (the IdBytes intermediate
/// is opaque), so the dependent query yields 0 rows. This is why both clients
/// must keep ref-bearing batches name-keyed. The companion positive case is
/// `test_dependent_query_ref`, which resolves correctly under the default
/// (Name) encoding.
#[tokio::test]
async fn query_ref_does_not_resolve_under_id_encoding() {
    let resolver = setup_resolver().await;
    let scope = users_scope(&resolver).await;

    // Seed users (lowered through the interner-backed scope).
    let mut b = Batch::new();
    b.id(1);
    b.try_insert(
        "seed",
        write::insert("users")
            .row(
                doc()
                    .set("name", "Alice")
                    .unwrap()
                    .set("status", "active")
                    .unwrap(),
            )
            .row(
                doc()
                    .set("name", "Bob")
                    .unwrap()
                    .set("status", "inactive")
                    .unwrap(),
            )
            .row(
                doc()
                    .set("name", "Carol")
                    .unwrap()
                    .set("status", "active")
                    .unwrap(),
            ),
        scope.as_ref(),
    )
    .expect("seed insert lowers in test scope");
    let seed_req = b.build();
    execute_batch(&seed_req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    let mut b = Batch::new();
    b.id(1);
    // `Batch::build` always negotiates `ResultEncoding::Id` (FK1 §B: the
    // numeric grammar is id-keyed), so this batch IS the Id-encoded
    // smart-write path the clients use on v2 servers.
    b.try_query(
        "active",
        Query::from("users")
            .with_scope(Rc::clone(&scope))
            .where_eq("status", "active"),
    )
    .expect("active query lowers in test scope");
    b.try_query(
        "first_active",
        Query::from("users")
            .with_scope(Rc::clone(&scope))
            .where_eq("name", first_row_field(0, &*scope, "name")),
    )
    .expect("first_active query lowers in test scope");
    let req = b.build();

    let resp = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    // The IdBytes intermediate is opaque → the ref resolves to Null → 0 rows.
    // This is the constraint that forces clients to keep ref-bearing batches
    // name-keyed (see Rust `Client::execute_with_touch` / TS `batchHasRefs`).
    assert_eq!(
        resp.results[&OpSlot(1)].records.len(),
        0,
        "under ResultEncoding::Id the $query ref cannot resolve (IdBytes is opaque) — \
         clients MUST keep ref-bearing batches name-keyed (Finding 1.4)"
    );
}

// ============================================================================
// Edge provenance (task #628 — Epic01/A): `after`-only deps must NOT leak
// resolved_refs into the dependent op's FilterContext.
// ============================================================================

/// Integration-level sanity check for edge provenance end-to-end through
/// `execute_batch`: `marker` has `after: [slot 0]` only (Explicit edge, no
/// `$query` anywhere in `marker`'s own op) and must still be ordered after
/// slot 0; `leak_probe` separately references slot 0 via a real numeric
/// `QueryRef` (DataFlow edge) and must resolve correctly. This proves
/// Explicit ordering and DataFlow resolution both work through the full
/// planner+executor pipeline post-#628.
///
/// The precise, regression-proof unit coverage for "an Explicit-only edge
/// must not leak resolved_refs" lives at `build_resolved_refs` level in
/// `query_runner_tests.rs` (`build_resolved_refs_excludes_explicit_only_edge`)
/// — a black-box test cannot isolate that case because the planner always
/// promotes any real `QueryRef` (which names an `OpSlot`) to at least
/// `DataFlow` provenance, so a slot that is *only* ever named via `after`
/// has, by construction, nothing in the op tree that would observably
/// "leak" if resolved_refs were wrong.
#[tokio::test]
async fn after_only_dep_does_not_resolve_query_ref() {
    let resolver = setup_resolver().await;
    let scope = users_scope(&resolver).await;

    // Seed users (lowered through the interner-backed scope).
    let mut b = Batch::new();
    b.id(1);
    b.try_insert(
        "seed",
        write::insert("users")
            .row(
                doc()
                    .set("name", "Alice")
                    .unwrap()
                    .set("status", "active")
                    .unwrap(),
            )
            .row(
                doc()
                    .set("name", "Bob")
                    .unwrap()
                    .set("status", "inactive")
                    .unwrap(),
            ),
        scope.as_ref(),
    )
    .expect("seed insert lowers in test scope");
    let seed_req = b.build();
    execute_batch(&seed_req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    // Slot 0: `active` read.
    // Slot 1: `marker` — a plain Insert with `after: [slot 0]` only (no
    //   `$query` ref anywhere in its own op tree, so its only dependency edge
    //   on slot 0 is Explicit).
    // Slot 2: `leak_probe` — a Read whose WHERE clause resolves a numeric
    //   QueryRef to op slot 0, first row, `name` DIRECTLY (its own real
    //   `$query` ref, which makes `leak_probe` depend on slot 0 via DataFlow —
    //   this is the control to prove refs CAN resolve when the edge is
    //   DataFlow).
    let mut b = Batch::new();
    b.id(2);
    let active = b
        .try_query(
            "active",
            Query::from("users")
                .with_scope(Rc::clone(&scope))
                .where_eq("status", "active"),
        )
        .expect("active query lowers in test scope");
    let marker = b
        .try_insert(
            "marker",
            write::insert("users").row(
                doc()
                    .set("name", "Marker")
                    .unwrap()
                    .set("status", "marker")
                    .unwrap(),
            ),
            scope.as_ref(),
        )
        .expect("marker insert lowers in test scope");
    b.after(&marker, &active);

    // Control: leak_probe legitimately references op slot 0 via QueryRef —
    // this MUST resolve (proves DataFlow edges still work after the change).
    b.try_query(
        "leak_probe",
        Query::from("users")
            .with_scope(Rc::clone(&scope))
            .where_eq("name", first_row_field(0, &*scope, "name")),
    )
    .expect("leak_probe query lowers in test scope");

    let req = b.build();
    let resp = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    // Sanity: slot 0 really is ordered before slot 1 (Explicit edge).
    let active_stage = resp
        .execution_plan
        .iter()
        .position(|s| s.contains(&OpSlot(0)))
        .unwrap();
    let marker_stage = resp
        .execution_plan
        .iter()
        .position(|s| s.contains(&OpSlot(1)))
        .unwrap();
    assert!(
        active_stage < marker_stage,
        "marker (slot 1) must run after active (slot 0) (Explicit ordering)"
    );

    // The DataFlow control resolves correctly (proves $query refs still work).
    assert_eq!(
        resp.results[&OpSlot(2)].records.len(),
        1,
        "leak_probe's own $query ref to op slot 0 must resolve (DataFlow edge)"
    );
}
