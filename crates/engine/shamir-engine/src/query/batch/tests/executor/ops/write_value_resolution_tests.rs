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
use shamir_query_builder::val::{self, add, col, cond, func, param, NavStepInput};
use shamir_query_builder::dict::FieldResolver;
use shamir_query_builder::write::{self, doc, LocalFieldDictionary};
use shamir_query_types::filter::FilterValue;
use shamir_query_types::read::{BindingSlot, FieldId, OpSlot, QueryRecord};
use shamir_query_types::write::DVal;
use shamir_types::access::Actor;
use shamir_types::core::interner::{Interner, InternerKey};
use shamir_types::mpack;
use shamir_types::record_view::RecordView;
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
) -> Rc<dyn FieldResolver> {
    let table = resolver.db.get_table(&resolver.repo, table).await.unwrap();
    let interner = table.interner().get().await.unwrap();
    let mut dict = LocalFieldDictionary::new();
    for name in fields {
        let key = interner.touch_ind(name).unwrap().into_key();
        dict.touch(name, FieldId::new(key.id()).unwrap()).unwrap();
    }
    table.interner().persist().await.unwrap();
    let scope: Rc<dyn FieldResolver> = Rc::new(dict);
    scope
}

// ---------------------------------------------------------------------------
// ID-aware result decoding helpers (shared with the extracted `overflow/`
// sibling modules via `use super::*;`).
//
// `Batch::build` always negotiates `ResultEncoding::Id`, so every result row
// arrives as `QueryRecord::IdBytes` — opaque id-keyed msgpack. The named
// getters (`get_value_str`/`get_value_i64`) read name-keyed rows and return
// `None` on every ID row; these helpers match the real `QueryRecord` variant
// and look values up by the field's actual [`FieldId`] from the same
// interner-backed scope that built the request.
// ---------------------------------------------------------------------------

/// Decode a result row into its id-keyed [`RecordView`], asserting the real
/// wire representation: `ResultEncoding::Id` rows must be
/// [`QueryRecord::IdBytes`] and the bytes must be valid id-keyed msgpack.
fn id_row_view(record: &QueryRecord) -> RecordView<'_> {
    match record {
        QueryRecord::IdBytes(bytes) => {
            RecordView::new(bytes).expect("IdBytes row must be valid id-keyed msgpack")
        }
        other => panic!(
            "ResultEncoding::Id rows must be QueryRecord::IdBytes, got {other:?}"
        ),
    }
}

/// ID-aware string read: resolve `field` to its real [`FieldId`] via the
/// interner-backed scope, then read that id-keyed slot from the decoded row.
fn id_row_str<'a>(
    view: &'a RecordView<'_>,
    scope: &dyn FieldResolver,
    field: &str,
) -> Option<&'a str> {
    let key = scope
        .field(field)
        .expect("field must resolve in the interner-backed scope")
        .get();
    view.get_str(InternerKey::new(key))
}

/// ID-aware integer read — same contract as [`id_row_str`].
fn id_row_i64(view: &RecordView<'_>, scope: &dyn FieldResolver, field: &str) -> Option<i64> {
    let key = scope
        .field(field)
        .expect("field must resolve in the interner-backed scope")
        .get();
    view.get_int(InternerKey::new(key))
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
        &*users_scope,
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
                            .field(&*users_scope, [NavStepInput::Key("name".to_string())])
                            .unwrap(),
                    )
                    .unwrap(),
            ),
            &*orders_scope,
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
    let view = id_row_view(&rows[0]);
    assert_eq!(
        id_row_str(&view, &*orders_scope, "owner"),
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
            .row(doc().set("name", "").unwrap().set("tag", "target").unwrap()),
        &*users_scope,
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
                .where_(filter::eq(&*users_scope, "tag", "target").expect("field must resolve"))
                .set(
                    doc()
                        .set(
                            "name",
                            source
                                .first()
                                .field(&*users_scope, [NavStepInput::Key("name".to_string())])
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
    let view = id_row_view(&rows[0]);
    assert_eq!(
        id_row_str(&view, &*users_scope, "name"),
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
        &*users_scope,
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
                                .field(&*users_scope, [NavStepInput::Key("name".to_string())])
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
    let view = id_row_view(&rows[0]);
    assert_eq!(
        id_row_str(&view, &*orders_scope, "owner"),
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
        &*users_scope,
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
    let view = id_row_view(&rows[0]);
    assert_eq!(
        id_row_str(&view, &*users_scope, "name_norm"),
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

#[path = "overflow/write_error_and_param_tests.rs"]
mod write_error_and_param_tests;
#[path = "overflow/write_fn_cond_marker_tests.rs"]
mod write_fn_cond_marker_tests;
