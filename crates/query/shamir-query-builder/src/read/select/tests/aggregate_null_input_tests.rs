//! Wire-contract tests: raw JSON is intentional because presence is the subject.

use shamir_query_types::filter::FilterValue;
use shamir_query_types::read::{FieldId, SelectItem};

use crate::dict::{DictError, FieldResolver};
use crate::{select, val};
use std::rc::Rc;

/// Deterministic test dictionary (FNV-1a spelling → stable nonzero id).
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

fn s() -> &'static dyn FieldResolver {
    &TestDict
}

/// Red before the fix: both aggregate variants lose explicit NULL on decode.
#[test]
fn builders_preserve_absent_null_and_expression_inputs_on_both_wires() {
    for (wire, absent, null, expression) in [
        (
            serde_json::json!({
                "type": "aggregate",
                "func": "count",
                "field": ["v"],
                "alias": 0,
                "distinct": false
            }),
            select::count(s(), "v", 0).expect("field resolved"),
            select::count_of(val::null(), 0),
            select::count_of(val::col(s(), "v").expect("field resolved"), 0),
        ),
        (
            serde_json::json!({
                "type": "aggregate_fn",
                "name": "median",
                "field": ["v"],
                "args": [],
                "alias": 0,
                "distinct": false
            }),
            select::agg_fn(s(), "median", "v", 0).expect("field resolved"),
            select::agg_fn_of("median", val::null(), 0),
            select::agg_fn_of("median", val::col(s(), "v").expect("field resolved"), 0),
        ),
    ] {
        for (input, item) in [
            (None, absent),
            (Some(serde_json::Value::Null), null),
            (
                Some(serde_json::json!({
                    "$ref": ["v"]
                })),
                expression,
            ),
        ] {
            let mut expected_wire = wire.clone();
            let mut expected_item = item.clone();
            // Expression builders use All as their placeholder; a real legacy
            // field here also proves that present input overrides that field.
            match &mut expected_item {
                SelectItem::Aggregate { field, .. } | SelectItem::AggregateFn { field, .. } => {
                    *field = shamir_query_types::read::AggregateField::Field(
                        shamir_query_types::read::IdPath::new(vec![fid("v")])
                            .expect("nonempty path"),
                    );
                }
                other => panic!("expected aggregate, got {other:?}"),
            }
            if let Some(input) = input {
                expected_wire["input"] = input;
            }
            let json = serde_json::to_string(&expected_wire).unwrap();
            let decoded: SelectItem = serde_json::from_str(&json).unwrap();
            assert_eq!(decoded, expected_item);
            assert_eq!(serde_json::to_value(&decoded).unwrap(), expected_wire);
            assert_eq!(serde_json::to_value(&expected_item).unwrap(), expected_wire);
            assert_eq!(
                serde_json::from_str::<SelectItem>(
                    &serde_json::to_string(&expected_item).unwrap(),
                )
                .unwrap(),
                expected_item,
            );

            let bytes = rmp_serde::to_vec_named(&expected_wire).unwrap();
            let decoded: SelectItem = rmp_serde::from_slice(&bytes).unwrap();
            assert_eq!(decoded, expected_item);
            let encoded = rmp_serde::to_vec_named(&expected_item).unwrap();
            assert_eq!(
                rmp_serde::from_slice::<serde_json::Value>(&encoded).unwrap(),
                expected_wire,
            );
            assert_eq!(
                rmp_serde::from_slice::<SelectItem>(&encoded).unwrap(),
                expected_item,
            );
            // Test the unmodified builder output as well as the field override.
            assert_eq!(
                serde_json::from_str::<SelectItem>(&serde_json::to_string(&item).unwrap()).unwrap(),
                item,
            );
            assert_eq!(
                rmp_serde::from_slice::<SelectItem>(&rmp_serde::to_vec_named(&item).unwrap())
                    .unwrap(),
                item,
            );
        }
    }
}

#[test]
fn literal_null_json_is_a_filter_value_not_an_absent_input() {
    assert_eq!(
        serde_json::from_str::<FilterValue>("null").unwrap(),
        FilterValue::Null,
    );
    assert_eq!(serde_json::to_string(&FilterValue::Null).unwrap(), "null");
}
