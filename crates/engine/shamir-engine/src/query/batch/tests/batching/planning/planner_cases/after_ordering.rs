//! Explicit `after` ordering, edge provenance, retired-grammar decode
//! rejections and multi-hop mixed chains.

use shamir_query_builder::batch::Batch;
use shamir_query_builder::query::Query;
use shamir_query_builder::write::doc;
use shamir_query_builder::{ddl, write};

use super::scope;
use crate::query::batch::{BatchError, BatchLimits, BatchPlanner, BatchRequest};
use shamir_query_types::batch::EdgeKind;
use shamir_query_types::read::OpSlot;

// ============================================================================
// EXPLICIT `after` ORDERING TESTS
// ============================================================================

#[test]
fn test_after_orders_into_later_stage() {
    // B has `after: ["a"]` with no $query refs — should land in a later stage.
    let mut b = Batch::new();
    b.id(1);
    let a = b.create_table("a", ddl::create_table("users").repo("main"));
    let rows = b
        .try_insert(
            "b",
            write::insert("users").row(doc().set("name", "Alice").unwrap()),
            &*scope(),
        )
        .unwrap();
    b.after(&rows, &a);
    let request = b.build();
    let plan = BatchPlanner::plan(&request.queries, &BatchLimits::default()).unwrap();

    assert_eq!(plan.stages.len(), 2);
    assert_eq!(plan.stages[0], vec![OpSlot(0)]);
    assert_eq!(plan.stages[1], vec![OpSlot(1)]);
    assert!(plan.dependencies[&OpSlot(1)].contains(&OpSlot(0)));
}

#[test]
fn test_after_unknown_alias_error() {
    // Planner-validation test: the builder's `after()` takes a Handle, so it
    // cannot construct an `after` naming a slot that isn't registered — which
    // is exactly the invalid input this test must feed the planner.
    // FK1 row 7: `after` entries are numeric op slots; the retired text-slot
    // form is refused at decode, so the invalid input is a numeric slot that
    // no declared op occupies.
    let mut b = Batch::new();
    b.id(1);
    b.try_insert(
        "a",
        write::insert("users").row(doc().set("name", "Alice").unwrap()),
        &*scope(),
    )
    .unwrap();
    let mut request = b.build();
    request
        .queries
        .get_mut(&OpSlot(0))
        .expect("op slot 0 declared")
        .after
        .push(OpSlot(99));
    let err = BatchPlanner::plan(&request.queries, &BatchLimits::default()).unwrap_err();
    assert!(
        matches!(
            &err,
            BatchError::UnknownAlias { alias, .. }
            if *alias == OpSlot(99)
        ),
        "expected UnknownAlias for slot 99, got: {:?}",
        err
    );
}

#[test]
fn test_after_circular_dependency() {
    // A mutual `after` (circular) needs forward slot references the
    // Handle-based `after()` cannot express — and that impossibility is the
    // point. This validation test mutates the request entries directly.
    let mut b = Batch::new();
    b.id(1);
    b.create_table("a", ddl::create_table("t1").repo("main"));
    b.create_table("b", ddl::create_table("t2").repo("main"));
    let mut request = b.build();
    request
        .queries
        .get_mut(&OpSlot(0))
        .expect("op slot 0 declared")
        .after
        .push(OpSlot(1));
    request
        .queries
        .get_mut(&OpSlot(1))
        .expect("op slot 1 declared")
        .after
        .push(OpSlot(0));
    let err = BatchPlanner::plan(&request.queries, &BatchLimits::default()).unwrap_err();
    assert!(
        matches!(err, BatchError::CircularDependency { .. }),
        "expected CircularDependency, got: {:?}",
        err
    );
}

#[test]
fn test_after_with_at_prefix_normalizes() {
    // RETIRED with the text grammar: `after: ["@a"]` normalization no longer
    // exists — FK1 row 7 `after` entries are numeric op slots, and the mpack!
    // helper can only emit string-keyed maps, so this positive case now goes
    // through the builder's numeric `after` (slot 0 <- slot 1).
    let mut b = Batch::new();
    b.id(1);
    let a = b.create_table("a", ddl::create_table("users").repo("main"));
    let rows = b
        .try_insert(
            "b",
            write::insert("users").row(doc().set("name", "Bob").unwrap()),
            &*scope(),
        )
        .unwrap();
    b.after(&rows, &a);
    let request = b.build();
    let plan = BatchPlanner::plan(&request.queries, &BatchLimits::default()).unwrap();

    assert_eq!(plan.stages.len(), 2);
    assert_eq!(plan.stages[0], vec![OpSlot(0)]);
    assert_eq!(plan.stages[1], vec![OpSlot(1)]);
    assert!(plan.dependencies[&OpSlot(1)].contains(&OpSlot(0)));
}

// ============================================================================
// EDGE PROVENANCE TESTS (task #628 — Epic01/A)
// ============================================================================

#[test]
fn edge_provenance_pure_after_is_explicit() {
    // b `after` a, with no `$query` ref between them → Explicit only.
    let mut b = Batch::new();
    b.id(1);
    let a = b.create_table("a", ddl::create_table("users").repo("main"));
    let rows = b
        .try_insert(
            "b",
            write::insert("users").row(doc().set("name", "Alice").unwrap()),
            &*scope(),
        )
        .unwrap();
    b.after(&rows, &a);
    let request = b.build();
    let plan = BatchPlanner::plan(&request.queries, &BatchLimits::default()).unwrap();

    let provenance = plan
        .edge_provenance
        .get(&OpSlot(1))
        .expect("b must have provenance entry");
    assert_eq!(provenance.get(&OpSlot(0)), Some(&EdgeKind::Explicit));
}

#[test]
fn edge_provenance_pure_query_ref_is_dataflow() {
    // orders depends on users purely via $query (where_eq) — no `after`.
    let mut b = Batch::new();
    b.id(1);
    let users = b
        .try_query("users", Query::from("users").with_scope(scope()))
        .unwrap();
    b.try_query(
        "orders",
        Query::from("orders")
            .with_scope(scope())
            .where_eq("user_id", users.all()),
    )
    .unwrap();
    let request = b.build();
    let plan = BatchPlanner::plan(&request.queries, &BatchLimits::default()).unwrap();

    let provenance = plan
        .edge_provenance
        .get(&OpSlot(1))
        .expect("orders must have provenance entry");
    assert_eq!(provenance.get(&OpSlot(0)), Some(&EdgeKind::DataFlow));
}

#[test]
fn edge_provenance_after_and_query_ref_on_same_alias_is_both() {
    // orders both `after`s users AND references it via $query — dedup with
    // both flags preserved (EdgeKind::Both), not an error.
    let mut b = Batch::new();
    b.id(1);
    let users = b
        .try_query("users", Query::from("users").with_scope(scope()))
        .unwrap();
    let orders = b
        .try_query(
            "orders",
            Query::from("orders")
                .with_scope(scope())
                .where_eq("user_id", users.all()),
        )
        .unwrap();
    b.after(&orders, &users);
    let request = b.build();
    let plan = BatchPlanner::plan(&request.queries, &BatchLimits::default()).unwrap();

    let provenance = plan
        .edge_provenance
        .get(&OpSlot(1))
        .expect("orders must have provenance entry");
    assert_eq!(provenance.get(&OpSlot(0)), Some(&EdgeKind::Both));
}

#[test]
fn after_with_bracket_path_tail_is_rejected() {
    // FK1 row 7: `after` entries are numeric op slots; the retired text form
    // (including a value-path tail like "users[0].id") is refused at decode,
    // not at planning.
    //
    // The fixture uses raw rmpv values because the `queries` map is keyed by
    // numeric op slots on the wire, and mpack! can only emit string-keyed
    // maps. The `after` entry stays a text string — exactly the retired form.
    let rv = |s: &str| rmpv::Value::String(s.into());
    let raw = rmpv::Value::Map(vec![
        (rv("id"), rmpv::Value::Integer(1.into())),
        (
            rv("queries"),
            rmpv::Value::Map(vec![
                (
                    rmpv::Value::Integer(0.into()),
                    rmpv::Value::Map(vec![(rv("from"), rv("users"))]),
                ),
                (
                    rmpv::Value::Integer(1.into()),
                    rmpv::Value::Map(vec![
                        (rv("insert_into"), rv("users")),
                        (rv("records_idmsgpack"), rmpv::Value::Array(vec![])),
                        (rv("after"), rmpv::Value::Array(vec![rv("users[0].id")])),
                    ]),
                ),
            ]),
        ),
    ]);
    let bytes = rmp_serde::to_vec_named(&raw).unwrap();
    assert!(
        rmp_serde::from_slice::<BatchRequest>(&bytes).is_err(),
        "retired text `after` slot must be refused at decode"
    );
}

#[test]
fn after_with_dot_path_tail_is_rejected() {
    // Same refusal for a dotted path tail: `after` is slot-only ordering.
    let rv = |s: &str| rmpv::Value::String(s.into());
    let raw = rmpv::Value::Map(vec![
        (rv("id"), rmpv::Value::Integer(1.into())),
        (
            rv("queries"),
            rmpv::Value::Map(vec![
                (
                    rmpv::Value::Integer(0.into()),
                    rmpv::Value::Map(vec![(rv("from"), rv("users"))]),
                ),
                (
                    rmpv::Value::Integer(1.into()),
                    rmpv::Value::Map(vec![
                        (rv("insert_into"), rv("users")),
                        (rv("records_idmsgpack"), rmpv::Value::Array(vec![])),
                        (rv("after"), rmpv::Value::Array(vec![rv("users.id")])),
                    ]),
                ),
            ]),
        ),
    ]);
    let bytes = rmp_serde::to_vec_named(&raw).unwrap();
    assert!(
        rmp_serde::from_slice::<BatchRequest>(&bytes).is_err(),
        "retired text `after` slot with dotted path must be refused at decode"
    );
}

// ============================================================================
// Multi-hop mixed chain (task #630 — Epic01/C gap #1)
// ============================================================================
//
// A -> B by pure `$query` (DataFlow), B -> C by pure `after` (Explicit),
// C -> D by BOTH `after` and `$query` on the same alias (Both). Existing
// coverage (edge_provenance_* tests above) only exercises each edge kind in
// isolation between a single pair of aliases; this test walks a >=3-hop
// chain mixing all three kinds end to end, and asserts both the stage
// ordering and the provenance recorded at each hop.

#[test]
fn multi_hop_chain_mixes_dataflow_explicit_and_both_edges() {
    let mut b = Batch::new();
    b.id(1);

    // A -> B: pure $query (DataFlow).
    let a = b
        .try_query("a", Query::from("t").with_scope(scope()))
        .unwrap();
    let b_h = b
        .try_query(
            "b",
            Query::from("t").with_scope(scope()).where_eq("x", a.all()),
        )
        .unwrap();

    // B -> C: pure `after` (Explicit) — C has no $query ref to b at all.
    let c = b
        .try_query("c", Query::from("t").with_scope(scope()))
        .unwrap();
    b.after(&c, &b_h);

    // C -> D: BOTH `after` AND `$query` on the same alias (Both).
    let d = b
        .try_query(
            "d",
            Query::from("t").with_scope(scope()).where_eq("y", c.all()),
        )
        .unwrap();
    b.after(&d, &c);

    let request = b.build();
    let plan = BatchPlanner::plan(&request.queries, &BatchLimits::default()).unwrap();

    // Strict 4-stage chain: a < b < c < d.
    assert_eq!(
        plan.stages.len(),
        4,
        "expected 4 sequential stages: {plan:?}"
    );
    assert_eq!(plan.stages[0], vec![OpSlot(0)]);
    assert_eq!(plan.stages[1], vec![OpSlot(1)]);
    assert_eq!(plan.stages[2], vec![OpSlot(2)]);
    assert_eq!(plan.stages[3], vec![OpSlot(3)]);

    // Provenance per hop.
    assert_eq!(
        plan.edge_provenance
            .get(&OpSlot(1))
            .and_then(|p| p.get(&OpSlot(0))),
        Some(&EdgeKind::DataFlow),
        "a->b must be DataFlow-only"
    );
    assert_eq!(
        plan.edge_provenance
            .get(&OpSlot(2))
            .and_then(|p| p.get(&OpSlot(1))),
        Some(&EdgeKind::Explicit),
        "b->c must be Explicit-only"
    );
    assert_eq!(
        plan.edge_provenance
            .get(&OpSlot(3))
            .and_then(|p| p.get(&OpSlot(2))),
        Some(&EdgeKind::Both),
        "c->d must be Both"
    );
}
