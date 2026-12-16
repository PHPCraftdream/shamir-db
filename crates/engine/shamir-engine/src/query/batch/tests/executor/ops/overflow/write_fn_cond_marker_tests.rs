//! Extracted from `write_value_resolution_tests.rs`: `$fn` marker
//! resolution (including `$ref` refusal and sibling coexistence) and
//! `$cond` branch resolution inside write values. Imports and shared
//! helpers (`fv_to_qv`, `table_scope`) come from the parent module via
//! `use super::*;`.

use super::*;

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
    let field_ref = mpack!({"$ref": ["email"]});
    let value = mpack!({"$fn": {"name": "strings/lower", "args": [
        @field_ref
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
    let ref_a = mpack!({"$ref": ["a"]});
    let nested = mpack!({"$expr": {"op": "add", "args": [
        @ref_a, 1
    ]}});
    let value = mpack!({"$fn": {"name": "math/abs", "args": [
        @nested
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
    let view = id_row_view(&rows[0]);
    assert_eq!(
        id_row_str(&view, &*orders_scope, "email_norm"),
        Some("j@x.com"),
        "the $fn+$ref field must be resolved by the table layer against the \
         row's own literal 'email' field"
    );
    assert_eq!(
        id_row_str(&view, &*orders_scope, "owner"),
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
        write::insert("orders").row(doc().set("total", 100).unwrap().set("band", band).unwrap()),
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
    let view = id_row_view(&rows[0]);
    assert_eq!(
        id_row_str(&view, &*orders_scope, "band"),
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
        write::insert("orders").row(doc().set("total", 10).unwrap().set("band", band).unwrap()),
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
    let view = id_row_view(&rows[0]);
    assert_eq!(id_row_str(&view, &*orders_scope, "band"), Some("low"));
}
