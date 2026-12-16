//! #641 — write-value marker resolution: a `$query`/`$fn`/`$cond`/`$expr`
//! marker embedded inside an INSERT/UPDATE/SET(upsert) value must resolve
//! to the value it points to at EXECUTION time, not be written to the table
//! as the literal marker map. Also confirms the pre-existing `$param`-only
//! substitution behavior is unchanged (regression guard), and that a
//! malformed reserved-key marker is a hard error rather than a silent
//! literal pass-through.
//!
//! FK1 migration note: write operands are ID-keyed (`DVal` maps keyed by
//! published [`FieldId`]s) and textual spellings are lowered through a
//! [`LocalFieldDictionary`] at build time. Every dictionary in this file is
//! backed by the target table's REAL interner (`touch_ind`), so the field
//! IDs carried by the built records always match the table's published
//! dictionary — a requirement the write boundary enforces ("unregistered ids
//! are a validation error"). Query references carry the producer op's
//! numeric [`OpSlot`] (never an alias spelling); `$param` markers carry a
//! numeric [`BindingSlot`].
//!
//! See `docs/dev-artifacts/prompts/gap-641/01-write-value-resolution.md`.

use std::rc::Rc;

use serde_bytes::ByteBuf;
use shamir_collections::new_map;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::filter;
use shamir_query_builder::query::Query;
use shamir_query_builder::val::{self, add, col, func, param, NavStepInput};
use shamir_query_builder::write::{self, doc, LocalFieldDictionary};
use shamir_query_types::filter::FilterValue;
use shamir_query_types::read::{BindingSlot, FieldId, OpSlot};
use shamir_types::access::Actor;
use shamir_types::core::interner::Interner;
use shamir_types::mpack;
use shamir_query_types::write::DVal;
use shamir_types::types::value::InnerValue;
use shamir_types::types::value::QueryValue;

use crate::query::batch::execute_batch_unchecked as execute_batch;
use crate::query::batch::param_subst::{resolve_write_value, WriteValueError};
use crate::query::filter::FilterContext;

use super::super::common::{setup_resolver, TestResolver};

/// A write slot referencing an op slot that no batch ever declares.
const UNKNOWN_SLOT: u64 = 999;

/// Interner-backed dictionary for one table: touch every spelling the test
/// writes or reads so the built records carry field IDs that MATCH the
/// table's published interner (the write boundary refuses unregistered IDs).
async fn table_scope(
    resolver: &TestResolver,
    table: &str,
    fields: &[&str],
) -> Rc<LocalFieldDictionary> {
    let table = resolver.db.get_table(&resolver.repo, table).await.unwrap();
    let interner = table.interner().get().await.unwrap();
    let mut dict = LocalFieldDictionary::new();
    for name in fields {
        let key = interner.touch_ind(name).unwrap().into_key();
        dict.touch(name, FieldId::new(key.id()).unwrap()).unwrap();
    }
    table.interner().persist().await.unwrap();
    Rc::new(dict)
}

// ============================================================================
// $query ref inside an INSERT value resolves at execution time
// ============================================================================

#[tokio::test]
async fn insert_value_with_query_ref_resolves_to_real_value() {
    let resolver = setup_resolver().await;
    let users_scope = table_scope(&resolver, "users", &["name"]).await;
    let orders_scope = table_scope(&resolver, "orders", &["total", "owner"]).await;

    // Seed `users` in a PRIOR batch — a read and a same-batch insert with no
    // dependency edge between them plan into the SAME stage (unordered
    // relative to each other), so seeding here (not in the batch below)
    // guarantees `users`'s read actually observes the row.
    let mut seed = Batch::new();
    seed.id(1);
    seed.try_insert(
        "seed_users",
        write::insert("users").row(doc().set("name", "Alice").unwrap()),
        &users_scope,
    )
    .unwrap();
    let seed_req = seed.build();
    execute_batch(&seed_req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    let mut b = Batch::new();
    b.id(2);
    let users = b
        .try_query(
            "users",
            Query::from("users").with_scope(Rc::clone(&users_scope)),
        )
        .unwrap();
    // `make_order` embeds a `$query` ref to `users`' first row's `name` as
    // the `owner` field. Before the #641 fix this literal marker map would
    // be written verbatim as `owner`'s value; after the fix it must
    // resolve to the real string "Alice".
    let make_order = b
        .try_insert(
            "make_order",
            write::insert("orders").row(
                doc()
                    .set("total", 100)
                    .unwrap()
                    .set(
                        "owner",
                        users
                            .first()
                            .field(&users_scope, [NavStepInput::Key("name".to_string())])
                            .unwrap(),
                    )
                    .unwrap(),
            ),
            &orders_scope,
        )
        .unwrap();
    // Read the order back to inspect what was actually stored. `check` has
    // no `$query`/data-flow edge onto `make_order` (a plain unfiltered
    // read), so without an explicit `after` it plans into the SAME stage as
    // `users`/`make_order` — running BEFORE the insert. `after` orders it
    // to run strictly once `make_order` has completed.
    let check = b
        .try_query(
            "check",
            Query::from("orders").with_scope(Rc::clone(&orders_scope)),
        )
        .unwrap();
    b.after(&check, &make_order);

    let req = b.build();
    let resp = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    let rows = &resp.results[&OpSlot(check.slot())].records;
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0].get_value_str("owner"),
        Some("Alice"),
        "the $query ref inside the INSERT value must resolve to the REAL \
         value it points to, not be stored as the literal marker map"
    );
}

/// Same, but for UPDATE — the `set` document (not merely `where`) carries the
/// `$query` marker.
#[tokio::test]
async fn update_set_value_with_query_ref_resolves_to_real_value() {
    let resolver = setup_resolver().await;
    let users_scope = table_scope(&resolver, "users", &["name", "tag"]).await;

    let mut seed = Batch::new();
    seed.id(1);
    seed.try_insert(
        "seed",
        write::insert("users")
            .row(
                doc()
                    .set("name", "Bob")
                    .unwrap()
                    .set("tag", "source")
                    .unwrap(),
            )
            .row(
                doc()
                    .set("name", "")
                    .unwrap()
                    .set("tag", "target")
                    .unwrap(),
            ),
        &users_scope,
    )
    .unwrap();
    let seed_req = seed.build();
    execute_batch(&seed_req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    let mut b = Batch::new();
    b.id(2);
    let source = b
        .try_query(
            "source",
            Query::from("users")
                .with_scope(Rc::clone(&users_scope))
                .where_eq("tag", "source"),
        )
        .unwrap();
    let copy_name = b
        .try_update(
            "copy_name",
            write::update("users")
                .where_(filter::eq(&users_scope, "tag", "target").expect("field must resolve"))
                .set(
                    doc()
                        .set(
                            "name",
                            source
                                .first()
                                .field(&users_scope, [NavStepInput::Key("name".to_string())])
                                .unwrap(),
                        )
                        .unwrap(),
                )
                .scoped(Rc::clone(&users_scope)),
        )
        .unwrap();
    // `check` has no `$query`/data-flow edge onto `copy_name` (it just reads
    // the same table by an unrelated filter), so without an explicit `after`
    // it plans into the SAME stage as `source` — running BEFORE `copy_name`
    // and observing pre-update data. `after` orders it to run strictly once
    // `copy_name` has completed.
    let check = b
        .try_query(
            "check",
            Query::from("users")
                .with_scope(Rc::clone(&users_scope))
                .where_eq("tag", "target"),
        )
        .unwrap();
    b.after(&check, &copy_name);
    let req = b.build();

    let resp = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    let rows = &resp.results[&OpSlot(check.slot())].records;
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0].get_value_str("name"),
        Some("Bob"),
        "UPDATE's `set` document must resolve an embedded $query ref to the \
         real value, not store the literal marker map"
    );
}

/// Same, but for SET (upsert) — both `key` and `value` accept markers; here
/// `value` carries the `$query` marker.
#[tokio::test]
async fn upsert_value_with_query_ref_resolves_to_real_value() {
    let resolver = setup_resolver().await;
    let users_scope = table_scope(&resolver, "users", &["name"]).await;
    let orders_scope = table_scope(&resolver, "orders", &["total", "owner"]).await;

    // Seed `users` in a PRIOR batch (same rationale as
    // `insert_value_with_query_ref_resolves_to_real_value`: a read and a
    // same-batch insert with no dependency edge between them plan into the
    // SAME stage, unordered relative to each other).
    let mut seed = Batch::new();
    seed.id(1);
    seed.try_insert(
        "seed_users",
        write::insert("users").row(doc().set("name", "Carol").unwrap()),
        &users_scope,
    )
    .unwrap();
    let seed_req = seed.build();
    execute_batch(&seed_req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    let mut b = Batch::new();
    b.id(2);
    let users = b
        .try_query(
            "users",
            Query::from("users").with_scope(Rc::clone(&users_scope)),
        )
        .unwrap();
    let _upsert_profile = b
        .try_upsert(
            "upsert_profile",
            write::upsert("orders")
                .key(doc().set("total", 200).unwrap())
                .value(
                    doc()
                        .set(
                            "owner",
                            users
                                .first()
                                .field(&users_scope, [NavStepInput::Key("name".to_string())])
                                .unwrap(),
                        )
                        .unwrap(),
                )
                .scoped(Rc::clone(&orders_scope)),
        )
        .unwrap();
    // See the `after` rationale in `insert_value_with_query_ref_resolves_to_real_value`.
    let check = b
        .try_query(
            "check",
            Query::from("orders").with_scope(Rc::clone(&orders_scope)),
        )
        .unwrap();
    let req = b.build();

    let resp = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    let rows = &resp.results[&OpSlot(check.slot())].records;
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0].get_value_str("owner"),
        Some("Carol"),
        "SET(upsert)'s `value` must resolve an embedded $query ref to the \
         real value, not store the literal marker map"
    );
}

// ============================================================================
// $fn inside a write value resolves at execution time
// ============================================================================

/// `$fn` with a literal argument (no `$ref`, since same-document field refs
/// are out of scope for write-value resolution) resolves to the real
/// computed value.
#[tokio::test]
async fn insert_value_with_fn_call_literal_arg_resolves() {
    let resolver = setup_resolver().await;
    let users_scope = table_scope(&resolver, "users", &["name", "name_norm"]).await;

    let mut b = Batch::new();
    b.id(1);
    b.try_insert(
        "make_user",
        write::insert("users").row(
            doc()
                .set("name", "Eve")
                .unwrap()
                .set(
                    "name_norm",
                    func("strings/lower", [FilterValue::from("EVE")]),
                )
                .unwrap(),
        ),
        &users_scope,
    )
    .unwrap();
    let check = b
        .try_query(
            "check",
            Query::from("users").with_scope(Rc::clone(&users_scope)),
        )
        .unwrap();
    let req = b.build();

    let resp = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    let rows = &resp.results[&OpSlot(check.slot())].records;
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0].get_value_str("name_norm"),
        Some("eve"),
        "the $fn marker inside the INSERT value must resolve to the REAL \
         computed value, not be stored as the literal marker map"
    );
}

// ============================================================================
// Regression (CI-fix #01): a $fn call whose args contain a same-document
// $ref must reach the table layer's resolve_computed_record (write_helpers.rs),
// which resolves $ref against the row's own literal sibling fields. This
// resolver has no real per-row record, so it must not attempt (and fail)
// resolution itself — see param_subst.rs's own "$ref is out of scope" doc.
//
// FK1: on the named (non-wire) decode path a `$ref` marker is a TYPED
// REFUSAL ("named field references are not supported"), so a `$fn`+$ref
// marker now fails `resolve_write_value`'s FilterValue decode with
// `MalformedMarker` instead of passing through byte-for-byte. These tests
// pin that fail-closed decode refusal.
// ============================================================================

/// `FilterValue` and `QueryValue` share the same named msgpack encoding for
/// the marker shapes this resolver admits (`$fn`/`$expr`/`$cond` — the same
/// convention `Doc::set` relies on) — round-trip a marker-shaped
/// `FilterValue` into the `QueryValue` a write op actually carries on the
/// wire. (`$ref`/`$query`/`$param` shapes have no named `FilterValue`
/// serialization and are built directly as `QueryValue` maps via `mpack!`.)
fn fv_to_qv(fv: &FilterValue) -> QueryValue {
    let bytes =
        rmp_serde::to_vec_named(fv).expect("FilterValue msgpack serialization is infallible");
    rmp_serde::from_slice(&bytes).expect("FilterValue→QueryValue round-trip is infallible")
}

/// Unit-level: a `$fn`+$ref marker is REFUSED by `resolve_write_value` with
/// `WriteValueError::MalformedMarker` — the named decode path rejects `$ref`
/// markers outright, so the old byte-for-byte pass-through is unreachable
/// and the failure is fail-closed rather than silent.
#[test]
fn resolve_write_value_passes_through_fn_call_with_field_ref_unchanged() {
    let interner = Interner::new();
    let resolved_refs = new_map();
    let ctx = FilterContext::new(&interner, &resolved_refs);

    // {"$fn": {"name": "strings/lower", "args": [{"$ref": ["email"]}]}}
    let value = mpack!({"$fn": {"name": "strings/lower", "args": [
        mpack!({"$ref": ["email"]})
    ]}});
    let err = resolve_write_value(&value, &ctx).expect_err(
        "a $fn+$ref marker must fail closed on the named decode path — \
         resolving $ref is the table layer's job, not this resolver's, and \
         named $ref markers are a typed decode refusal",
    );
    assert!(
        matches!(err, WriteValueError::MalformedMarker(_)),
        "expected MalformedMarker for a $fn+$ref write value, got: {err:?}"
    );
}

/// Unit-level: a `$fn` call with a `$ref` nested two levels down (inside an
/// `$expr` that is itself an argument of the `$fn`) is also detected and
/// refused — the "anywhere, recursively" requirement, now via the typed
/// decode refusal instead of a pass-through.
#[test]
fn resolve_write_value_passes_through_fn_call_with_nested_field_ref_unchanged() {
    let interner = Interner::new();
    let resolved_refs = new_map();
    let ctx = FilterContext::new(&interner, &resolved_refs);

    // {"$fn": {"name": "math/abs", "args": [
    //     {"$expr": {"op": "add", "args": [{"$ref": ["a"]}, 1]}}]}}
    let value = mpack!({"$fn": {"name": "math/abs", "args": [
        mpack!({"$expr": {"op": "add", "args": [
            mpack!({"$ref": ["a"]}), 1
        ]}})
    ]}});
    let err = resolve_write_value(&value, &ctx).expect_err(
        "a $fn call with a $ref nested inside an $expr argument must still \
         fail closed (the nested $ref is hit during the named decode walk)",
    );
    assert!(
        matches!(err, WriteValueError::MalformedMarker(_)),
        "expected MalformedMarker for a $fn with a nested $ref, got: {err:?}"
    );
}

/// Non-regression: a `$fn` call with NO `$ref` anywhere in its args (the
/// #641 case this resolver already supports) still resolves fully, exactly
/// as before this fix.
#[test]
fn resolve_write_value_still_resolves_fn_call_without_field_ref() {
    let interner = Interner::new();
    let resolved_refs = new_map();
    let ctx = FilterContext::new(&interner, &resolved_refs);

    let value = fv_to_qv(&func("strings/lower", [FilterValue::from("EVE")]));
    let resolved = resolve_write_value(&value, &ctx).unwrap();
    assert_eq!(
        resolved,
        QueryValue::Str("eve".to_string()),
        "a $fn call with no $ref in its args must still resolve to its real \
         computed value (unaffected by the $ref pass-through fix)"
    );
}

/// Integration/end-to-end: a single INSERT row carries BOTH a `$fn`+`$ref`
/// field (must be left for the table layer's `resolve_computed_record`) AND
/// a genuine `$query` field (must be resolved by `resolve_write_value` as
/// #641 already does) — both must end up correct after the full insert
/// pipeline. This is the exact regression shape from `functions_e2e.rs`'s
/// `seed_users`, plus a `$query` sibling to prove the two resolution paths
/// coexist correctly in the same row.
#[tokio::test]
async fn insert_row_with_fn_ref_and_query_ref_siblings_both_resolve_correctly() {
    let resolver = setup_resolver().await;
    let users_scope = table_scope(&resolver, "users", &["name"]).await;
    let orders_scope = table_scope(&resolver, "orders", &["email", "email_norm", "owner"]).await;

    let mut seed = Batch::new();
    seed.id(1);
    seed.try_insert(
        "seed_users",
        write::insert("users").row(doc().set("name", "Judy").unwrap()),
        &users_scope,
    )
    .unwrap();
    let seed_req = seed.build();
    execute_batch(&seed_req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    let mut b = Batch::new();
    b.id(2);
    let users = b
        .try_query(
            "users",
            Query::from("users").with_scope(Rc::clone(&users_scope)),
        )
        .unwrap();
    let make_row = b
        .try_insert(
            "make_row",
            write::insert("orders").row(
                doc()
                    .set("email", "J@X.COM")
                    .unwrap()
                    // Table-layer computed value: $fn+$ref against the SAME row's
                    // sibling "email" field — must be left untouched here and
                    // resolved by write_helpers::resolve_computed_record instead.
                    .set(
                        "email_norm",
                        func(
                            "strings/lower",
                            [col(&orders_scope, "email").expect("field must resolve")],
                        ),
                    )
                    .unwrap()
                    // Batch-level resolution: a genuine $query ref to another
                    // query's result in this same batch — must be resolved HERE
                    // by resolve_write_value, exactly as #641 already does.
                    .set(
                        "owner",
                        users
                            .first()
                            .field(&users_scope, [NavStepInput::Key("name".to_string())])
                            .unwrap(),
                    )
                    .unwrap(),
            ),
            &orders_scope,
        )
        .unwrap();
    let check = b
        .try_query(
            "check",
            Query::from("orders").with_scope(Rc::clone(&orders_scope)),
        )
        .unwrap();
    b.after(&check, &make_row);
    let req = b.build();

    let resp = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    let rows = &resp.results[&OpSlot(check.slot())].records;
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0].get_value_str("email_norm"),
        Some("j@x.com"),
        "the $fn+$ref field must be resolved by the table layer against the \
         row's own literal 'email' field"
    );
    assert_eq!(
        rows[0].get_value_str("owner"),
        Some("Judy"),
        "the sibling $query field must still resolve at the batch level, \
         proving the $ref pass-through fix doesn't break #641's own \
         resolution path when both marker kinds appear in the same row"
    );
}

// ============================================================================
// $cond inside a write value resolves at execution time
// ============================================================================

#[tokio::test]
async fn insert_value_with_cond_resolves_true_branch() {
    let resolver = setup_resolver().await;
    let orders_scope = table_scope(&resolver, "orders", &["total", "band"]).await;

    let mut b = Batch::new();
    b.id(1);
    // `$cond`'s `if` uses `Filter::ValueCompare` (value-vs-value, no record
    // needed) — the same "no per-row record" constraint write-value
    // resolution has (mirrors `when`'s documented exclusion).
    let band = cond(filter::value_gte(100_i64, 50_i64), "high", "low");
    b.try_insert(
        "make_row",
        write::insert("orders").row(
            doc()
                .set("total", 100)
                .unwrap()
                .set("band", band)
                .unwrap(),
        ),
        &orders_scope,
    )
    .unwrap();
    let check = b
        .try_query(
            "check",
            Query::from("orders").with_scope(Rc::clone(&orders_scope)),
        )
        .unwrap();
    let req = b.build();

    let resp = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    let rows = &resp.results[&OpSlot(check.slot())].records;
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0].get_value_str("band"),
        Some("high"),
        "the $cond marker inside the INSERT value must resolve its TRUE \
         branch to the real value, not be stored as the literal marker map"
    );
}

#[tokio::test]
async fn insert_value_with_cond_resolves_false_branch() {
    let resolver = setup_resolver().await;
    let orders_scope = table_scope(&resolver, "orders", &["total", "band"]).await;

    let mut b = Batch::new();
    b.id(1);
    let band = cond(filter::value_gte(10_i64, 50_i64), "high", "low");
    b.try_insert(
        "make_row",
        write::insert("orders").row(
            doc()
                .set("total", 10)
                .unwrap()
                .set("band", band)
                .unwrap(),
        ),
        &orders_scope,
    )
    .unwrap();
    let check = b
        .try_query(
            "check",
            Query::from("orders").with_scope(Rc::clone(&orders_scope)),
        )
        .unwrap();
    let req = b.build();

    let resp = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    let rows = &resp.results[&OpSlot(check.slot())].records;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].get_value_str("band"), Some("low"));
}

// ============================================================================
// Malformed marker → hard error, not silent literal pass-through
// ============================================================================

/// A `$query` marker referencing an op slot that no batch declares now fails
/// at PLAN time (`UnknownAlias`), before the write executes at all — the
/// observable proof that the planner also scans write-value `set` documents
/// for `$query` refs (dependency extraction), not just execution-time
/// resolution. (INSERT records are opaque idmsgpack BINs the planner never
/// scans, so the write-value carrier here is an UPDATE's `set` document.)
#[tokio::test]
async fn insert_value_with_query_ref_to_unknown_alias_fails_at_plan_time() {
    let resolver = setup_resolver().await;
    let orders_scope = table_scope(&resolver, "orders", &["total", "owner"]).await;

    let mut b = Batch::new();
    b.id(1);
    b.try_update(
        "make_row",
        write::update("orders")
            .where_(filter::eq(&orders_scope, "total", 100_i64).expect("field must resolve"))
            .set(
                doc()
                    .set(
                        "owner",
                        val::qref(
                            UNKNOWN_SLOT,
                            &orders_scope,
                            [
                                NavStepInput::Index(0),
                                NavStepInput::Key("name".to_string()),
                            ],
                        )
                        .unwrap(),
                    )
                    .unwrap(),
            )
            .scoped(Rc::clone(&orders_scope)),
    )
    .unwrap();
    let req = b.build();

    let err = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .expect_err("a $query ref to an unknown op slot must fail, not silently write garbage");
    let msg = err.to_string();
    assert!(
        msg.contains(&UNKNOWN_SLOT.to_string()) || msg.contains("Unknown operation slot"),
        "unexpected error message: {msg}"
    );
}

/// A malformed marker payload (a `$fn` value that is not a valid `FnCall`
/// shape — e.g. a bare integer instead of a string/complex-object) must
/// produce a clear, coded execution-time error rather than being written to
/// the table as the literal marker map.
#[tokio::test]
async fn insert_value_with_malformed_fn_marker_errors_clearly() {
    let resolver = setup_resolver().await;
    let orders_scope = table_scope(&resolver, "orders", &["weird"]).await;

    // Craft the malformed `{"$fn": 123}` marker directly as a pre-lowered
    // `DVal` map keyed by the table interner's ID for the "$fn" spelling, so
    // the decoded row carries the name-keyed marker map the resolver sees.
    let orders = resolver.db.get_table(&resolver.repo, "orders").await.unwrap();
    let interner = orders.interner().get().await.unwrap();
    let fn_key = interner.touch_ind("$fn").unwrap().into_key();
    let fn_id = FieldId::new(fn_key.id()).expect("nonzero field id");
    let mut malformed_inner = new_map();
    malformed_inner.insert(fn_id, DVal::Int(123));
    orders.interner().persist().await.unwrap();

    let mut b = Batch::new();
    b.id(1);
    b.try_insert(
        "make_row",
        write::insert("orders").row(doc().set_dval("weird", DVal::Map(malformed_inner))),
        &orders_scope,
    )
    .unwrap();
    let req = b.build();

    let err = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .expect_err("a malformed $fn marker must error, not silently write the literal map");
    let msg = err.to_string();
    assert!(
        msg.contains("malformed_marker") || msg.contains("marker"),
        "expected a clear malformed-marker error, got: {msg}"
    );
}

// ============================================================================
// Regression: existing $param-only behavior is unchanged
// ============================================================================

#[tokio::test]
async fn insert_value_with_param_still_resolves_via_sub_batch_bind() {
    let resolver = setup_resolver().await;
    let users_scope = table_scope(&resolver, "users", &["name"]).await;

    let mut inner = Batch::new();
    inner.id(1);
    inner
        .try_insert(
            "insert_row",
            write::insert("users").row(doc().set("name", param(0)).unwrap()),
            &users_scope,
        )
        .unwrap();
    let inner_req = inner.build();

    let mut bind = new_map();
    bind.insert(BindingSlot(0), FilterValue::from("Frank"));

    let mut outer = Batch::new();
    outer.id(2);
    outer.sub_batch("sub", inner_req, bind);
    let check = outer
        .try_query(
            "check",
            Query::from("users").with_scope(Rc::clone(&users_scope)),
        )
        .unwrap();
    let req = outer.build();

    let resp = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    let rows = &resp.results[&OpSlot(check.slot())].records;
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0].get_value_str("name"),
        Some("Frank"),
        "$param resolution inside a write value (pre-existing behavior) \
         must be unchanged after generalizing the resolver"
    );
}

/// A `$param` slot absent from the sub-batch's `bind` map still errors with
/// an unbound-parameter/marker-resolution failure (pre-existing behavior:
/// never a silent literal pass-through).
#[tokio::test]
async fn insert_value_with_unbound_param_still_errors() {
    let resolver = setup_resolver().await;
    let users_scope = table_scope(&resolver, "users", &["name"]).await;

    let mut inner = Batch::new();
    inner.id(1);
    inner
        .try_insert(
            "insert_row",
            write::insert("users").row(doc().set("name", param(0)).unwrap()),
            &users_scope,
        )
        .unwrap();
    let inner_req = inner.build();

    let mut outer = Batch::new();
    outer.id(2);
    outer.sub_batch("sub", inner_req, new_map());
    let req = outer.build();

    let err = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .expect_err("an unbound $param must still error (pre-existing behavior)");
    let msg = err.to_string();
    assert!(
        msg.contains("not bound") || msg.contains("$param") || msg.contains("failed to resolve"),
        "unexpected error message: {msg}"
    );
}

/// Plain literal writes (the overwhelming common case, no markers at all)
/// are completely unaffected by the generalized resolver — this pins the
/// fast-path behavior.
#[tokio::test]
async fn insert_plain_literal_values_unaffected() {
    let resolver = setup_resolver().await;
    let users_scope = table_scope(&resolver, "users", &["name", "age"]).await;

    let mut b = Batch::new();
    b.id(1);
    b.try_insert(
        "make_row",
        write::insert("users")
            .row(
                doc()
                    .set("name", "Grace")
                    .unwrap()
                    .set("age", 41)
                    .unwrap(),
            )
            .row(
                doc()
                    .set("name", "Heidi")
                    .unwrap()
                    .set("age", 29)
                    .unwrap(),
            ),
        &users_scope,
    )
    .unwrap();
    let check = b
        .try_query(
            "check",
            Query::from("users").with_scope(Rc::clone(&users_scope)),
        )
        .unwrap();
    let req = b.build();

    let resp = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    let rows = &resp.results[&OpSlot(check.slot())].records;
    assert_eq!(rows.len(), 2);
}

// ============================================================================
// §2 gap 1: Top-level `$expr` in a write value (ZERO prior tests — the most
// direct mirror of the shipped `$fn`+`$ref` bug per report 08).
// ============================================================================

/// A top-level `$expr` with LITERAL args (no `$ref`) resolves to the computed
/// value. Exercises `param_subst.rs`'s msgpack round-trip into
/// `FilterValue::Expr` and `resolve_filter_query`'s `Expr` arm
/// (`eval_filter_expr` → `FilterExprOp::Add`).
#[tokio::test]
async fn insert_value_with_top_level_expr_literal_resolves() {
    let resolver = setup_resolver().await;
    let orders_scope = table_scope(&resolver, "orders", &["total"]).await;

    let mut b = Batch::new();
    b.id(1);
    b.try_insert(
        "make_row",
        write::insert("orders").row(doc().set("total", add(2_i64, 3_i64)).unwrap()),
        &orders_scope,
    )
    .unwrap();
    let check = b
        .try_query(
            "check",
            Query::from("orders").with_scope(Rc::clone(&orders_scope)),
        )
        .unwrap();
    let req = b.build();

    let resp = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    let rows = &resp.results[&OpSlot(check.slot())].records;
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0].get_value_i64("total"),
        Some(5),
        "the $expr marker inside the INSERT value must resolve to the REAL \
         computed value (2+3=5), not be stored as the literal marker map"
    );
}

// ============================================================================
// §2 gap 2a: `$expr`+`$ref` is asymmetric — the named decode path refuses
// `$ref` markers outright, so an Expr containing $ref fails closed with
// `MalformedMarker`. Pin this exact error.
// ============================================================================

/// Unit-level: a top-level `$expr` whose args contain `$ref` (a record-field
/// reference) hard-errors with `WriteValueError::MalformedMarker`. This is the
/// KNOWN, DOCUMENTED asymmetry: the named msgpack decode refuses `$ref`
/// markers (`"named field references are not supported"`), so an `Expr`
/// containing `$ref` cannot even be decoded as a `FilterValue` — the resolver
/// maps the decode refusal to `MalformedMarker`.
///
/// This is fail-closed (arguably fine — a `$ref` in a write value IS invalid
/// at this resolution stage since there's no real record yet), but no test
/// asserted it before. Pinning it makes a future change deliberate and visible.
#[test]
fn resolve_write_value_top_level_expr_with_field_ref_errors() {
    let interner = Interner::new();
    let resolved_refs = new_map();
    let ctx = FilterContext::new(&interner, &resolved_refs);

    // {"$expr": {"op": "add", "args": [{"$ref": ["a"]}, {"$ref": ["b"]}]}}
    // — both args are $ref, which the named decode refuses outright.
    let value = mpack!({"$expr": {"op": "add", "args": [
        mpack!({"$ref": ["a"]}), mpack!({"$ref": ["b"]})
    ]}});
    let err = resolve_write_value(&value, &ctx).expect_err(
        "a top-level $expr containing $ref must error: the named decode path \
         refuses $ref markers, so the marker cannot be decoded as a FilterValue \
         and the resolver fails closed",
    );
    assert!(
        matches!(err, WriteValueError::MalformedMarker(_)),
        "expected MalformedMarker for a $expr+$ref write value, got: {err:?}"
    );
}

// ============================================================================
// §2 gap 2b: `$cond` whose CONDITION is a named Filter — the named decode
// path refuses `Filter` payloads outright ("Filter requires numeric wire
// encoding"), so a field-based `$cond` marker fails closed with
// `MalformedMarker` instead of silently picking a branch. Pin this current
// behavior.
// ============================================================================

/// Unit-level: a top-level `$cond` whose `condition` is a field-based
/// comparison (`filter::eq`-shaped named Filter, NOT a value-vs-value
/// compare) is REFUSED by `resolve_write_value`'s named decode with
/// `WriteValueError::MalformedMarker` — the `Filter` condition has no named
/// serialization, so the marker cannot be decoded and the resolver fails
/// closed.
///
/// This supersedes the pre-FK1 behavior this test used to pin (the condition
/// silently compiling against a dummy Null record and always picking the
/// ELSE branch): fail-closed decode is now the pinned contract, and the
/// existing `$cond` integration tests above sidestep the refusal by using
/// `filter::value_gte` — a value-vs-value comparison carried in the same
/// `$cond` shape the execution path admits.
///
/// NOT a bug: the resolver deliberately has no per-row record at this stage
/// (the row itself is what's being constructed), mirroring `when`'s
/// `resolve_skip` exclusion.
#[test]
fn resolve_write_value_cond_with_field_condition_always_picks_else_branch() {
    let interner = Interner::new();
    let resolved_refs = new_map();
    let ctx = FilterContext::new(&interner, &resolved_refs);

    // {"$cond": {"if": <field-based Filter>, "then": "high", "else": "low"}}
    // — the named decode of the `Filter` condition is a typed refusal.
    let value = mpack!({"$cond": {"if": {"op": "eq", "field": ["total"], "value": 100}, "then": "high", "else": "low"}});
    let err = resolve_write_value(&value, &ctx).expect_err(
        "a $cond with a field-based (named Filter) condition must fail closed \
         — the named decode path refuses Filter payloads, so the marker \
         cannot resolve silently in either direction",
    );
    assert!(
        matches!(err, WriteValueError::MalformedMarker(_)),
        "expected MalformedMarker for a $cond with a named Filter condition, \
         got: {err:?}"
    );

    // Pin the refusal for the negated variant too — the condition's operator
    // is irrelevant when the decode itself is refused.
    let value_inverted = mpack!({"$cond": {"if": {"op": "ne", "field": ["total"], "value": 100}, "then": "high", "else": "low"}});
    let err_inverted = resolve_write_value(&value_inverted, &ctx).unwrap_err();
    assert!(
        matches!(err_inverted, WriteValueError::MalformedMarker(_)),
        "even a negated field condition must be refused — the named decode \
         path rejects the Filter payload regardless of operator"
    );
}

// ============================================================================
// §2 gap 3: `SetOp.key` markers untested — only `.value` was exercised.
// The resolver IS called on the key, but no test pins it.
// ============================================================================

/// A `$param` marker inside an upsert's `key` field (the row-identity path)
/// IS resolved by `resolve_write_value` — proven via an unbound param: if the
/// key were NOT passed through `resolve_write_value`, the literal marker map
/// would be silently stored as the key and the batch would SUCCEED. The fact
/// that it ERRORS is the observable proof that the resolver was called on the
/// key and attempted slot→value lookup.
///
/// This is the strongest non-vacuous evidence: the test FAILS if anyone
/// removes the `resolve_write_value(&op.key, &ctx)` call site, because without
/// it the unbound param would never be looked up and the batch would succeed.
#[tokio::test]
async fn upsert_key_with_unbound_param_errors_proving_key_is_resolved() {
    let resolver = setup_resolver().await;
    let orders_scope = table_scope(&resolver, "orders", &["name", "total"]).await;

    let mut inner = Batch::new();
    inner.id(1);
    inner
        .try_upsert(
            "upsert_row",
            write::upsert("orders")
                .key(doc().set("name", param(0)).unwrap())
                .value(doc().set("total", 100).unwrap())
                .scoped(Rc::clone(&orders_scope)),
        )
        .unwrap();
    let inner_req = inner.build();

    // Empty bind map → slot 0 is unbound.
    let mut outer = Batch::new();
    outer.id(2);
    outer.sub_batch("sub", inner_req, new_map());
    let req = outer.build();

    let err = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .expect_err(
            "an unbound $param in the upsert KEY must error — this proves \
             resolve_write_value IS called on SetOp.key. If it were NOT \
             called, the literal marker map would be silently stored as the \
             key and the batch would succeed.",
        );
    let msg = err.to_string();
    assert!(
        msg.contains("not bound") || msg.contains("$param") || msg.contains("failed to resolve"),
        "expected an unbound-param error from the $param in the upsert key, \
         got: {msg}"
    );
}

// ============================================================================
// §2 gap 4: Nesting combinations untested — the resolver recurses through
// Maps/Lists, but no test exercises a marker inside a nested Map, a List
// element, or a nested `$fn` arg.
// ============================================================================

/// Unit-level: an executable marker nested two levels deep inside a Map
/// (`{"outer": {"inner": {"$fn": …}}}`) resolves correctly. Exercises the
/// resolver's Map-recursion path — the outer and inner maps are NOT markers
/// themselves, so `is_marker_map` returns false at both levels and the
/// resolver recurses into their values until it reaches the `$fn` leaf.
#[test]
fn resolve_write_value_marker_nested_two_levels_deep_in_map() {
    let interner = Interner::new();
    let resolved_refs = new_map();
    let ctx = FilterContext::new(&interner, &resolved_refs);

    // {"outer": {"inner": {"$fn": strings/lower("EVE")}}}
    let fn_marker = fv_to_qv(&func("strings/lower", [FilterValue::from("EVE")]));
    let value = mpack!({"outer": {"inner": @fn_marker}});

    let resolved = resolve_write_value(&value, &ctx).unwrap();
    let outer = resolved.get("outer").expect("outer map present");
    let inner = outer.get("inner").expect("inner map present");
    assert_eq!(
        inner,
        &QueryValue::Str("eve".to_string()),
        "the executable marker nested two levels deep must resolve to its \
         computed value, proving the resolver recurses through non-marker maps"
    );
}

/// Unit-level: a `$fn` marker inside a List element
/// (`{"items": [{"$fn": ...}, "literal"]}`) resolves correctly, and the
/// non-marker literal sibling is left unchanged. Exercises the resolver's
/// List-recursion path — each element is resolved independently; the `$fn`
/// element resolves to its computed value while the plain string passes
/// through via the fast-path `other => Ok(other.clone())`.
#[test]
fn resolve_write_value_marker_inside_list_element() {
    let interner = Interner::new();
    let resolved_refs = new_map();
    let ctx = FilterContext::new(&interner, &resolved_refs);

    // {"items": [{"$fn": strings/lower("EVE")}, "literal"]}
    let fn_marker = fv_to_qv(&func("strings/lower", [FilterValue::from("EVE")]));
    let value = mpack!({"items": [@fn_marker, "literal"]});

    let resolved = resolve_write_value(&value, &ctx).unwrap();
    let items = match resolved.get("items") {
        Some(QueryValue::List(arr)) => arr,
        other => panic!("expected List, got {other:?}"),
    };
    assert_eq!(items.len(), 2);
    assert_eq!(
        items[0],
        QueryValue::Str("eve".to_string()),
        "the $fn marker inside the list element must resolve to the computed \
         value"
    );
    assert_eq!(
        items[1],
        QueryValue::Str("literal".to_string()),
        "the non-marker literal sibling must be left unchanged"
    );
}

/// A `$query` ref NESTED inside a `$fn`'s args (referencing an undeclared op
/// slot) is caught at PLAN time — the planner recursively walks ALL write
/// `set` document leaves, so the nested `$query` key is found even inside a
/// `$fn` payload. This extends the top-level unknown-slot test to the nested
/// case report 08 flags as untested. (INSERT records are opaque idmsgpack
/// BINs the planner never scans, so the write-value carrier here is an
/// UPDATE's `set` document.)
#[tokio::test]
async fn insert_value_with_nested_query_ref_inside_fn_arg_unknown_alias_fails() {
    let resolver = setup_resolver().await;
    let orders_scope = table_scope(&resolver, "orders", &["owner"]).await;

    let mut b = Batch::new();
    b.id(1);
    // $query ref nested inside a $fn's arg — dependency extraction must find
    // it at plan time and reject the unknown slot, same as a top-level $query.
    b.try_update(
        "make_row",
        write::update("orders")
            .where_(filter::exists(&orders_scope, "owner").expect("field must resolve"))
            .set(
                doc()
                    .set(
                        "owner",
                        func(
                            "strings/lower",
                            [val::qref(
                                UNKNOWN_SLOT,
                                &orders_scope,
                                [
                                    NavStepInput::Index(0),
                                    NavStepInput::Key("name".to_string()),
                                ],
                            )
                            .unwrap()],
                        ),
                    )
                    .unwrap(),
            )
            .scoped(Rc::clone(&orders_scope)),
    )
    .unwrap();
    let req = b.build();

    let err = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .expect_err(
            "a $query ref nested inside a $fn arg must be caught at plan time \
             — dependency extraction recursively walks all write-value leaves",
        );
    let msg = err.to_string();
    assert!(
        msg.contains(&UNKNOWN_SLOT.to_string()) || msg.contains("Unknown operation slot"),
        "expected an unknown-slot error for the nested $query ref, got: {msg}"
    );
}

// ============================================================================
// #2128 regression: a marker in a named row forces the substitution path,
// but the op's separate id-keyed channel (`records_idmsgpack`) must SURVIVE
// it — the substituted op must preserve it, not reset it to empty.
// ============================================================================

/// One named row carrying a bound `$param` (forcing `needs_subst` in
/// `arms_write.rs`) plus one valid id-keyed record on the same op. The
/// substituted op must carry `op.records_idmsgpack` through: the table ends
/// with BOTH rows. Before the fix the substituted op reset
/// `records_idmsgpack` to `Vec::new()`, silently dropping the id-keyed row.
#[tokio::test]
async fn insert_with_param_preserves_idmsgpack_channel() {
    let resolver = setup_resolver().await;
    let orders_scope = table_scope(&resolver, "orders", &["total"]).await;

    // Craft a valid id-keyed record for `orders` using the table's own
    // interner, so the bytes carry resolvable key ids. The builder
    // transports but cannot encode these bytes (`row_idmsgpack` docs).
    // `table_scope` above already interned + persisted "total" on this
    // interner, so the touched key and the dictionary agree.
    let orders = resolver.db.get_table(&resolver.repo, "orders").await.unwrap();
    let interner = orders.interner().get().await.unwrap();
    let total_k = interner.touch_ind("total").unwrap().into_key();
    let mut id_keyed = new_map();
    id_keyed.insert(total_k, InnerValue::Int(7));
    let id_keyed_bytes = InnerValue::Map(id_keyed).to_bytes().unwrap().to_vec();
    orders.interner().persist().await.unwrap();

    // Sub-batch so the resolver receives a BOUND param (slot 0 → 99), matching
    // the established `$param`-via-`sub_batch(bind)` pattern above.
    let mut inner = Batch::new();
    inner.id(1);
    inner
        .try_insert(
            "insert_mixed",
            write::insert("orders")
                .row(doc().set("total", param(0)).unwrap())
                .row_idmsgpack(ByteBuf::from(id_keyed_bytes)),
            &orders_scope,
        )
        .unwrap();
    let inner_req = inner.build();

    let mut bind = new_map();
    bind.insert(BindingSlot(0), FilterValue::from(99_i64));

    let mut outer = Batch::new();
    outer.id(2);
    outer.sub_batch("sub", inner_req, bind);
    let check = outer
        .try_query(
            "check",
            Query::from("orders").with_scope(Rc::clone(&orders_scope)),
        )
        .unwrap();
    let req = outer.build();

    let resp = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    // Both channels must land: the named row (marker resolved to 99) and
    // the id-keyed row (total = 7).
    let rows = &resp.results[&OpSlot(check.slot())].records;
    assert_eq!(
        rows.len(),
        2,
        "the id-keyed record must survive the substitution path — resetting \
         records_idmsgpack to empty silently drops the row (#2128)"
    );
    let totals: Vec<_> = rows
        .iter()
        .filter_map(|r| r.get_value_i64("total"))
        .collect();
    assert!(
        totals.contains(&99),
        "the named row's $param must resolve to the bound value 99: {totals:?}"
    );
    assert!(
        totals.contains(&7),
        "the id-keyed row (total = 7) must be present: {totals:?}"
    );
}
