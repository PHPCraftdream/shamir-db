//! Extracted from `write_value_resolution_tests.rs`: `$fn` marker
//! resolution (plus the fail-closed refusal of a same-row `$ref` inside an
//! INSERT template) and `$cond` branch resolution inside write values.
//! Imports and shared helpers (`table_scope`) come from the parent module
//! via `use super::*;`.
//!
//! FK1 typing: `resolve_write_value` takes TYPED `DVal` operands
//! (`DVal::Map` keyed by `FieldId`, `DVal::Executable(FilterValue)`), so the
//! direct resolver unit tests below build `DVal` operands directly — they
//! never construct name-keyed `QueryValue` marker maps. The refusal of
//! `$ref` on the *named* decode path is a codec-boundary contract of
//! `shamir-query-types` (`read/filter_value_decoder.rs`) and is asserted
//! there (`named_decode_refuses_*` test), not against the resolver.

use super::*;

use crate::query::batch::tests::executor::common::default_repo_scope;
use shamir_query_types::batch::BatchError;
use shamir_query_types::filter::{FilterExpr, FilterExprOp};
use shamir_query_types::read::{FieldTarget, IdPath};

/// A single-segment `$ref` operand pointing at the field with numeric `id`
/// (typed: no named decode involved).
fn field_ref(id: u64) -> FilterValue {
    FilterValue::FieldRef {
        path: FieldTarget::Source(
            IdPath::new(vec![FieldId::new(id).expect("nonzero field id")])
                .expect("non-empty id path"),
        ),
    }
}

/// Unit-level (typed operand): a `$fn`+$ref marker carried as
/// `DVal::Executable` PASSES THROUGH `resolve_write_value` unchanged — the
/// resolver deliberately leaves `$fn` calls whose args contain `$ref` for
/// the table layer's `resolve_computed_record` (see param_subst.rs's
/// "$ref is out of scope" doc), so the pass-through the function name pins
/// is the real contract.
#[test]
fn resolve_write_value_passes_through_fn_call_with_field_ref_unchanged() {
    let interner = Interner::new();
    let resolved_refs = new_map();
    let ctx = FilterContext::new(&interner, &resolved_refs);

    // $fn(strings/lower($ref(email))) as a typed executable operand.
    let value = DVal::Executable(func("strings/lower", [field_ref(1)]));
    let resolved = resolve_write_value(&value, &ctx).unwrap();
    assert_eq!(
        resolved, value,
        "a $fn+$ref executable operand must pass through unchanged — \
         resolving $ref is the table layer's job, not this resolver's"
    );
}

/// CODEC BOUNDARY: on the named (non-wire) decode path a `$ref` marker is a
/// TYPED REFUSAL ("named field references are not supported" in
/// `read/filter_value_decoder.rs`), so a name-keyed `{"$ref": [...]}` map
/// can never become a `FilterValue`/`DVal::Executable` operand in the first
/// place. This refusal lives in the codec, not in the `DVal` resolver.
#[test]
fn named_decode_refuses_field_ref_marker_at_codec_boundary() {
    let bytes = rmp_serde::to_vec_named(&mpack!({"$ref": ["email"]}))
        .expect("QueryValue named serialization is infallible");
    let err = rmp_serde::from_slice::<FilterValue>(&bytes)
        .expect_err("named $ref markers must be a typed decode refusal");
    let msg = err.to_string();
    assert!(
        msg.contains("named field references are not supported"),
        "expected the typed named-decode refusal, got: {msg}"
    );
}

/// Unit-level (typed operand): a `$fn` call with a `$ref` nested two levels
/// down (inside an `$expr` that is itself an argument of the `$fn`) is also
/// detected and passed through unchanged — the "anywhere, recursively"
/// requirement, pinned as the pass-through contract it actually is.
#[test]
fn resolve_write_value_passes_through_fn_call_with_nested_field_ref_unchanged() {
    let interner = Interner::new();
    let resolved_refs = new_map();
    let ctx = FilterContext::new(&interner, &resolved_refs);

    // $fn(math/abs($expr(op=add, args=[$ref(a), 1]))) as a typed operand.
    let nested = FilterValue::Expr {
        expr: FilterExpr {
            op: FilterExprOp::Add,
            args: vec![field_ref(1), FilterValue::Int(1)],
        },
    };
    let value = DVal::Executable(func("math/abs", [nested]));
    let resolved = resolve_write_value(&value, &ctx).unwrap();
    assert_eq!(
        resolved, value,
        "a $fn call with a $ref nested inside an $expr argument must still \
         pass through unchanged (the nested $ref is detected by the \
         resolver's recursive scan and left for the table layer)"
    );
}

/// Non-regression (typed operand): a `$fn` call with NO `$ref` anywhere in
/// its args (the #641 case this resolver already supports) still resolves
/// fully, exactly as before this fix — to a `DVal` scalar.
#[test]
fn resolve_write_value_still_resolves_fn_call_without_field_ref() {
    let interner = Interner::new();
    let resolved_refs = new_map();
    let ctx = FilterContext::new(&interner, &resolved_refs);

    let value = DVal::Executable(func("strings/lower", [FilterValue::from("EVE")]));
    let resolved = resolve_write_value(&value, &ctx).unwrap();
    assert_eq!(
        resolved,
        DVal::String("eve".to_string()),
        "a $fn call with no $ref in its args must still resolve to its real \
         computed value (unaffected by the $ref pass-through fix)"
    );
}

/// Integration/end-to-end: a `$ref` nested in a `$fn` inside an INSERT
/// template cannot be resolved at the batch layer (`resolve_insert_dval` in
/// param_subst.rs — no per-row record exists at batch resolution time), so it
/// is refused fail-closed with the typed insert-operand error before anything
/// is staged. The table layer separately resolves `$fn` against the row's
/// literal sibling fields (`resolve_computed_dval` in write_helpers.rs) but a
/// `$ref` operand is never resolved there. A sibling `$query` marker in the
/// same row does not rescue it, and nothing is staged.
#[tokio::test]
async fn insert_row_with_fn_ref_and_query_ref_siblings_is_refused_before_staging() {
    let resolver = setup_resolver().await;
    let wire_scope = default_repo_scope(&resolver.db).await;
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
    let seed_req = {
        seed.scopes([wire_scope.clone()]);
        seed.build()
    };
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
    b.try_insert(
        "make_row",
        write::insert("orders").row(
            doc()
                .set("email", "J@X.COM")
                .unwrap()
                // Same-row computed value: `$ref(email)` inside `$fn` has
                // no per-row record at batch resolution time and is refused
                // fail-closed by the batch layer (`resolve_insert_dval`).
                .set(
                    "email_norm",
                    func(
                        "strings/lower",
                        [col(&orders_scope, "email").expect("field must resolve")],
                    ),
                )
                .unwrap()
                // Genuine batch `$query` reference; must not make the
                // refused insert template succeed.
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
    let req = {
        b.scopes([wire_scope.clone()]);
        b.build()
    };

    let err = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .expect_err("a same-row $fn($ref) insert template must be refused before staging");
    let message = match err {
        BatchError::QueryError { message, .. } => message,
        other => panic!("expected BatchError::QueryError, got {other:?}"),
    };
    assert!(
        message.contains("insert record operand") && message.contains("failed to resolve"),
        "expected the typed unresolvable insert-operand refusal, got: {message}"
    );

    // Fail-closed: nothing may have been staged for `orders`.
    let mut verify = Batch::new();
    verify.id(3);
    let verify_check = verify
        .try_query(
            "check",
            Query::from("orders").with_scope(Rc::clone(&orders_scope)),
        )
        .unwrap();
    let verify_req = {
        verify.scopes([wire_scope.clone()]);
        verify.build()
    };
    let verify_resp = execute_batch(&verify_req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();
    let rows = &verify_resp.results[&OpSlot(verify_check.slot())].records;
    assert!(
        rows.is_empty(),
        "the refused insert must stage no orders row, got {rows:?}"
    );
}

// ============================================================================
// $cond inside a write value resolves at execution time
// ============================================================================

#[tokio::test]
async fn insert_value_with_cond_resolves_true_branch() {
    let resolver = setup_resolver().await;
    let wire_scope = default_repo_scope(&resolver.db).await;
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
    let req = {
        b.scopes([wire_scope.clone()]);
        b.build()
    };

    let resp = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    let rows = &resp.results[&OpSlot(check.slot())].records;
    assert_eq!(rows.len(), 1);
    assert_eq!(
        direct_row_str(&rows[0], &resolver, "orders", "band").await,
        Some("high".to_owned()),
        "the $cond marker inside the INSERT value must resolve its TRUE \
         branch to the real value, not be stored as the literal marker map"
    );
}

#[tokio::test]
async fn insert_value_with_cond_resolves_false_branch() {
    let resolver = setup_resolver().await;
    let wire_scope = default_repo_scope(&resolver.db).await;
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
    let req = {
        b.scopes([wire_scope.clone()]);
        b.build()
    };

    let resp = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    let rows = &resp.results[&OpSlot(check.slot())].records;
    assert_eq!(rows.len(), 1);
    assert_eq!(
        direct_row_str(&rows[0], &resolver, "orders", "band").await,
        Some("low".to_owned())
    );
}
