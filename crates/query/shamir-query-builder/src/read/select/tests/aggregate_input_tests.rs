use shamir_query_types::read::{AggFunc, AggregateField, FieldId, SelectItem};

use crate::dict::{DictError, FieldResolver};
use crate::select;
use crate::val::{col, lit, mul, param, qref};
use std::rc::Rc;

// ── dictionary scope ─────────────────────────────────────────────────

/// Deterministic test dictionary: every spelling maps to a stable nonzero
/// `FieldId` (FNV-1a), mirroring a repo-published dump without network I/O.
#[derive(Debug, Clone, Copy, Default)]
struct TestDict;

fn fid(name: &str) -> FieldId {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in name.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    FieldId::new(hash).expect("FNV-1a hash must be nonzero")
}

impl FieldResolver for TestDict {
    fn field(&self, name: &str) -> Result<FieldId, DictError> {
        Ok(fid(name))
    }
}

fn scope() -> Rc<dyn FieldResolver> {
    Rc::new(TestDict)
}

fn col_v() -> shamir_query_types::filter::FilterValue {
    col(scope().as_ref(), "v").expect("field resolved")
}

#[test]
fn expression_builders_keep_input_separate_from_factory_args() {
    let input = mul(
        col_v(),
        qref(
            0,
            scope().as_ref(),
            [crate::val::NavStepInput::Key("[0].m".to_string())],
        )
        .expect("field resolved"),
    );
    let items = [
        select::sum_of(input.clone(), 0),
        select::avg_of(input.clone(), 1),
        select::min_of(input.clone(), 2),
        select::max_of(input.clone(), 3),
        select::count_of(input.clone(), 4),
    ];
    for (item, expected) in items.into_iter().zip([
        AggFunc::Sum,
        AggFunc::Avg,
        AggFunc::Min,
        AggFunc::Max,
        AggFunc::Count,
    ]) {
        match item {
            SelectItem::Aggregate {
                func,
                field,
                input: actual,
                distinct,
                ..
            } => {
                assert_eq!(func, expected);
                assert_eq!(field, AggregateField::All);
                assert_eq!(actual, Some(input.clone()));
                assert!(!distinct);
            }
            other => panic!("expected aggregate, got {other:?}"),
        }
    }
    let item = select::agg_fn_with_args_of("percentile", input.clone(), 5, [lit(0.9)]);
    match item {
        SelectItem::AggregateFn {
            input: actual,
            args,
            ..
        } => {
            assert_eq!(actual, Some(input));
            assert_eq!(args, vec![lit(0.9)]);
        }
        other => panic!("expected library aggregate, got {other:?}"),
    }
}

#[test]
fn expression_aggregates_roundtrip_json_and_named_msgpack() {
    let input = mul(col_v(), param(0));
    for item in [
        select::avg_of(input.clone(), 0),
        select::agg_distinct_of(AggFunc::Sum, input.clone(), 1),
        select::agg_fn_of("median", input.clone(), 2),
        select::agg_fn_distinct_of("array_agg", input.clone(), 3),
        select::agg_fn_with_args_of("percentile", input, 4, [lit(0.5)]),
    ] {
        let json = serde_json::to_string(&item).unwrap();
        assert!(json.contains("\"input\":"));
        assert_eq!(serde_json::from_str::<SelectItem>(&json).unwrap(), item);
        let bytes = rmp_serde::to_vec_named(&item).unwrap();
        assert_eq!(rmp_serde::from_slice::<SelectItem>(&bytes).unwrap(), item);
    }
}

#[test]
fn old_aggregate_wire_payloads_are_unchanged() {
    // Raw JSON is intentional: these are wire compatibility vectors (FK1:
    // aliases travel as numeric output slots, not presentation strings).
    let fixtures = [
        (
            r#"{
                "type": "aggregate",
                "func": "sum",
                "field": ["v"],
                "alias": 0,
                "distinct": false
            }"#,
            select::sum(scope().as_ref(), "v", 0).expect("field resolved"),
        ),
        (
            r#"{
                "type": "aggregate_fn",
                "name": "median",
                "field": ["v"],
                "args": [],
                "alias": 0,
                "distinct": false
            }"#,
            select::agg_fn(scope().as_ref(), "median", "v", 0).expect("field resolved"),
        ),
    ];
    for (wire, expected) in fixtures {
        let decoded: SelectItem = serde_json::from_str(wire).unwrap();
        assert_eq!(decoded, expected);
        let legacy: serde_json::Value = serde_json::from_str(wire).unwrap();
        assert_eq!(serde_json::to_value(&expected).unwrap(), legacy);
        let bytes = rmp_serde::to_vec_named(&legacy).unwrap();
        assert_eq!(
            rmp_serde::from_slice::<SelectItem>(&bytes).unwrap(),
            expected
        );
    }
}

#[test]
fn explicit_null_input_overrides_legacy_field_semantics() {
    // Raw JSON is intentional: this tests explicit NULL on the wire.
    let wire = r#"{
        "type": "aggregate",
        "func": "sum",
        "field": ["v"],
        "input": null,
        "alias": 0
    }"#;
    let item: SelectItem = serde_json::from_str(wire).unwrap();
    let mut expected = select::sum_of(crate::val::null(), 0);
    if let SelectItem::Aggregate { field, .. } = &mut expected {
        *field = AggregateField::Field(
            shamir_query_types::read::IdPath::new(vec![fid("v")]).expect("nonempty path"),
        );
    }
    assert_eq!(item, expected);
    let encoded = serde_json::to_value(item).unwrap();
    assert_eq!(encoded.get("input"), Some(&serde_json::Value::Null));
}
