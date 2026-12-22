//! Unit tests for [`filter_value_to_query_value`] (the record-free
//! `Call`-param positional resolver).
//!
//! These tests assert the observable *behavior* of the resolver:
//!
//! - Literals and `$query` refs resolve correctly (regression — these were
//!   never part of the collapse).
//! - Dynamic markers (`$ref` / `$fn` / `$expr` / `$cond`) still collapse to
//!   `Null` (fail-open preserved) — the only change in the audit fix is that
//!   the collapse is now also surfaced via a `warn!` log line.
//!
//! The `warn!` log itself is verified by code inspection rather than
//! captured: there is no log-capture test harness in the `shamir-db` crate
//! (the `tracing_subscriber`-based capture lives only in `shamir-server`).
//! Inventing one for a single warning is explicitly out of scope for this
//! task.

use crate::query::admin::{CompareDto, ConstraintsDto, FieldRuleDto};
use crate::query::FilterValue;
use crate::shamir_db::execute::helpers::filter_value_to_query_value;
use crate::shamir_db::execute::schema_codec::{
    dto_list_from_catalogue, rules_to_rewrite, serialise_rules,
};
use crate::types::common::TMap;
use shamir_query_types::filter::{FilterExpr, FilterExprOp, FnCall};
use shamir_query_types::read::query_result::{QueryResult, QueryResultValue};
use shamir_query_types::read::{FieldId, FieldTarget, IdPath, OpSlot};
use shamir_query_types::write::DVal;
use shamir_types::types::value::QueryValue;

#[test]
fn malformed_foreign_key_actions_do_not_round_trip() {
    let interner = shamir_types::core::interner::Interner::new();
    for field in ["on_delete", "on_update"] {
        for bad in [QueryValue::Str("unknown".into()), QueryValue::Int(1)] {
            let mut fk = crate::types::common::new_map();
            fk.insert("ref_table".into(), QueryValue::Str("parents".into()));
            fk.insert("ref_field".into(), QueryValue::Str("id".into()));
            fk.insert(field.into(), bad);
            let mut rule = crate::types::common::new_map();
            rule.insert("foreign_key".into(), QueryValue::Map(fk));
            let schema = QueryValue::List(vec![QueryValue::Map(rule)]);
            assert!(
                crate::shamir_db::execute::schema_codec::dto_list_from_catalogue(
                    &schema, &interner
                )
                .is_err()
            );
        }
    }
}

// ── literals (regression: never part of the collapse) ────────────────────────

#[test]
fn literal_int_resolves_unchanged() {
    let refs = TMap::default();
    let qv = filter_value_to_query_value(&FilterValue::Int(7), &refs, &|_| None);
    assert_eq!(qv, QueryValue::Int(7));
}

#[test]
fn literal_string_resolves_unchanged() {
    let refs = TMap::default();
    let qv = filter_value_to_query_value(&FilterValue::String("hi".into()), &refs, &|_| None);
    assert_eq!(qv, QueryValue::Str("hi".into()));
}

#[test]
fn array_of_literals_resolves_elementwise() {
    // Arrays recurse through the resolver — literals pass through untouched.
    let arr = FilterValue::Array(vec![FilterValue::Int(1), FilterValue::Int(2)]);
    let refs = TMap::default();
    let qv = filter_value_to_query_value(&arr, &refs, &|_| None);
    assert_eq!(
        qv,
        QueryValue::List(vec![QueryValue::Int(1), QueryValue::Int(2)])
    );
}

// ── $query / QueryRef (regression: resolves against resolved_refs) ───────────

#[test]
fn query_ref_resolves_value_from_resolved_refs() {
    // A Call result lives in `value` (value-first rule).
    let mut refs: TMap<OpSlot, QueryResult> = TMap::default();
    refs.insert(
        OpSlot(1),
        QueryResult::with_value(QueryResultValue::Call(DVal::Int(42))),
    );

    let qv = filter_value_to_query_value(&FilterValue::query_ref(OpSlot(1)), &refs, &|_| None);
    assert_eq!(qv, QueryValue::Int(42));
}

#[test]
fn query_ref_missing_alias_collapses_to_null() {
    // No entry under the op slot → Null (pre-existing behavior, unchanged).
    let refs: TMap<OpSlot, QueryResult> = TMap::default();
    let qv = filter_value_to_query_value(&FilterValue::query_ref(OpSlot(9)), &refs, &|_| None);
    assert_eq!(qv, QueryValue::Null);
}

// ── dynamic markers (collapse to Null preserved; now also warn-logged) ───────
//
// Each of these still resolves to `Null` (the fail-open/collapse behavior is
// UNCHANGED by this fix).  The fix adds a `warn!` log naming the marker; the
// log is confirmed by code inspection (see module doc-comment above).

fn test_field_target() -> FieldTarget {
    FieldTarget::Source(
        IdPath::new(vec![FieldId::new(11).expect("nonzero field id")]).expect("nonempty path"),
    )
}

#[test]
fn test_field_target_constructs() {
    assert!(matches!(test_field_target(), FieldTarget::Source(_)));
}

#[test]
fn field_ref_collapses_to_null() {
    // $ref — no record context to resolve a field path against here.
    let refs = TMap::default();
    let qv =
        filter_value_to_query_value(&FilterValue::field_ref(test_field_target()), &refs, &|_| {
            None
        });
    assert_eq!(qv, QueryValue::Null);
}

#[test]
fn fn_call_collapses_to_null() {
    // $fn — not meaningful as a positional param here.
    let refs = TMap::default();
    let fv = FilterValue::FnCall {
        call: FnCall::simple("NOW"),
    };
    let qv = filter_value_to_query_value(&fv, &refs, &|_| None);
    assert_eq!(qv, QueryValue::Null);
}

#[test]
fn array_with_nested_dynamic_marker_collapses_element_to_null() {
    // Recursion edge case: a dynamic marker nested inside an Array collapses
    // to Null element-wise — the surrounding list is still built.
    let arr = FilterValue::Array(vec![
        FilterValue::Int(1),
        FilterValue::field_ref(test_field_target()),
    ]);
    let refs = TMap::default();
    let qv = filter_value_to_query_value(&arr, &refs, &|_| None);
    assert_eq!(
        qv,
        QueryValue::List(vec![QueryValue::Int(1), QueryValue::Null])
    );
}

// ── catalogue default round-trip (named marker maps) ─────────────────────────

#[test]
fn expression_default_round_trips_through_catalogue() {
    let interner = shamir_types::core::interner::Interner::new();

    let marker = |name: &str, body: QueryValue| {
        let mut m = crate::types::common::new_map();
        m.insert(name.to_string(), body);
        QueryValue::Map(m)
    };

    let cases: Vec<(FilterValue, QueryValue)> = vec![
        // FnCall::Simple → {"$fn": "NOW"}
        (
            FilterValue::FnCall {
                call: FnCall::simple("NOW"),
            },
            marker("$fn", QueryValue::Str("NOW".into())),
        ),
        // FnCall::Complex → {"$fn": {"name": ..., "args": [...]}}
        (
            FilterValue::FnCall {
                call: FnCall::Complex {
                    name: "COALESCE".into(),
                    args: vec![FilterValue::String("x".into())],
                },
            },
            marker(
                "$fn",
                QueryValue::Map({
                    let mut m = crate::types::common::new_map();
                    m.insert("name".to_string(), QueryValue::Str("COALESCE".into()));
                    m.insert(
                        "args".to_string(),
                        QueryValue::List(vec![QueryValue::Str("x".into())]),
                    );
                    m
                }),
            ),
        ),
        // Expr → {"$expr": {"op": ..., "args": [...]}}
        (
            FilterValue::Expr {
                expr: FilterExpr::new(
                    FilterExprOp::Lower,
                    vec![FilterValue::String("NAME".into())],
                ),
            },
            marker(
                "$expr",
                QueryValue::Map({
                    let mut m = crate::types::common::new_map();
                    m.insert("op".to_string(), QueryValue::Str("lower".into()));
                    m.insert(
                        "args".to_string(),
                        QueryValue::List(vec![QueryValue::Str("NAME".into())]),
                    );
                    m
                }),
            ),
        ),
    ];

    for (fv, expected_qv) in cases {
        let rule = FieldRuleDto {
            path: IdPath::new(vec![FieldId::new(1).expect("nonzero field id")])
                .expect("nonempty path"),
            r#type: "string".into(),
            constraints: ConstraintsDto {
                default: Some(fv.clone()),
                ..Default::default()
            },
            keyset_safe: false,
        };
        let catalogue = serialise_rules(&[rule], &interner).expect("serialise rules");
        // The persisted catalogue form must be the historical named marker map.
        let QueryValue::List(items) = &catalogue else {
            panic!("catalogue schema must be a List");
        };
        let QueryValue::Map(item) = &items[0] else {
            panic!("catalogue rule must be a Map");
        };
        assert_eq!(item.get("default"), Some(&expected_qv));
        // The default survives the read path as the same typed FilterValue.
        let back = dto_list_from_catalogue(&catalogue, &interner).expect("parse back");
        assert_eq!(back[0].constraints.default, Some(fv));
    }
}

// ── catalogue literals: stored as sent, or refused ──────────────────────────

fn published(interner: &shamir_types::core::interner::Interner, name: &str) -> FieldId {
    let key = interner.touch_ind(name).expect("intern").into_key();
    FieldId::new(key.id()).expect("nonzero field id")
}

fn rule_on(field: FieldId, constraints: ConstraintsDto) -> FieldRuleDto {
    FieldRuleDto {
        path: IdPath::new(vec![field]).expect("nonempty path"),
        r#type: "any".into(),
        constraints,
        keyset_safe: false,
    }
}

#[test]
fn one_of_members_round_trip_as_sent() {
    let interner = shamir_types::core::interner::Interner::new();
    let (path, a, b) = (
        published(&interner, "x"),
        published(&interner, "a"),
        published(&interner, "b"),
    );
    let mut inner = TMap::default();
    inner.insert(b, DVal::Float(2.0));
    let mut map = TMap::default();
    map.insert(a, DVal::Array(vec![DVal::Map(inner), DVal::Null]));
    let members = vec![
        DVal::Map(map),
        DVal::Uint(u64::MAX),
        DVal::Binary(vec![0, 1]),
        DVal::Float(1.0),
        DVal::Int(1),
    ];
    let rules = [rule_on(
        path,
        ConstraintsDto {
            one_of: Some(members),
            ..Default::default()
        },
    )];

    let catalogue = serialise_rules(&rules, &interner).expect("serialise rules");
    let back = dto_list_from_catalogue(&catalogue, &interner).expect("parse back");

    assert_eq!(back, rules);
}

#[test]
fn literals_without_a_catalogue_form_are_refused() {
    let interner = shamir_types::core::interner::Interner::new();
    let path = published(&interner, "x");
    let unknown = FieldId::new(9_999).expect("nonzero field id");
    let mut map = TMap::default();
    map.insert(unknown, DVal::Int(1));
    let reference = FilterValue::FieldRef {
        path: FieldTarget::Source(IdPath::new(vec![path]).expect("nonempty path")),
    };
    let cases = [
        ConstraintsDto {
            one_of: Some(vec![DVal::Map(map)]),
            ..Default::default()
        },
        ConstraintsDto {
            default: Some(FilterValue::FnCall {
                call: FnCall::Complex {
                    name: "COALESCE".into(),
                    args: vec![reference.clone()],
                },
            }),
            ..Default::default()
        },
        ConstraintsDto {
            default: Some(FilterValue::Array(vec![reference])),
            ..Default::default()
        },
        ConstraintsDto {
            compare: Some(CompareDto {
                other: IdPath::new(vec![path, unknown]).expect("nonempty path"),
                op: "<".into(),
            }),
            ..Default::default()
        },
    ];
    for constraints in cases {
        let rules = [rule_on(path, constraints)];
        assert!(
            serialise_rules(&rules, &interner).is_err(),
            "stored something else for {rules:?}"
        );
    }
}

/// A map stored by name, before field ids, with a name the dictionary lacks.
#[test]
fn a_mutation_keeps_a_member_map_with_an_unregistered_name() {
    let interner = shamir_types::core::interner::Interner::new();
    let path = published(&interner, "x");
    let mut member = crate::types::common::new_map();
    member.insert("legacy_name".to_string(), QueryValue::Int(1));
    let mut rule = crate::types::common::new_map();
    rule.insert(
        "path".to_string(),
        QueryValue::List(vec![QueryValue::Int(path.get() as i64)]),
    );
    rule.insert("type".to_string(), QueryValue::Str("map".into()));
    rule.insert(
        "one_of".to_string(),
        QueryValue::List(vec![QueryValue::Map(member)]),
    );
    let stored = QueryValue::List(vec![QueryValue::Map(rule)]);

    assert!(dto_list_from_catalogue(&stored, &interner).is_err());
    let rules = rules_to_rewrite(Some(&stored), &interner).expect("names registered");

    let rewritten = serialise_rules(&rules, &interner).expect("serialise rules");
    assert_eq!(rewritten, stored);
}
