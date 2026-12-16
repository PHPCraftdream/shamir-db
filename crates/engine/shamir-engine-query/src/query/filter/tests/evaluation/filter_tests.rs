//! Filter construction & wire round-trip tests (numeric grammar).
//!
//! The retired named wire grammar (`{"op":"eq","field":"status"}`) must be
//! refused; every Filter/FilterValue round-trips through the numeric wire
//! codec with `IdPath` field paths and slot/typed operands.

use shamir_query_types::wire::codec::{wire_decode, wire_encode, with_named_mode};
use shamir_types::mpack;
use shamir_types::types::value::QueryValue;

use crate::query::filter::{Filter, FilterValue};
use shamir_query_types::read::FieldTarget;

/// A one-segment numeric field path for field id 1.
fn path1() -> shamir_query_types::read::IdPath {
    shamir_query_types::read::IdPath::new(vec![shamir_query_types::read::FieldId::new(1).unwrap()])
        .unwrap()
}

/// Round-trip a Filter through the numeric wire codec.
fn numeric_roundtrip(filter: &Filter) -> Filter {
    let bytes = wire_encode(filter).expect("numeric encode Filter");
    wire_decode(&bytes).expect("numeric decode Filter")
}

#[test]
fn test_filter_eq_roundtrips_numeric_field_path() {
    let filter = Filter::Eq {
        field: FieldTarget::Source(path1()),
        value: FilterValue::String("active".to_string()),
    };
    let back = numeric_roundtrip(&filter);
    assert_eq!(back, filter);
    assert!(matches!(
        back,
        Filter::Eq { ref field, ref value }
            if *field
                == FieldTarget::Source(path1())
                && *value == FilterValue::String("active".to_string())
    ));
}

#[test]
fn test_filter_ne_roundtrips() {
    let filter = Filter::Ne {
        field: FieldTarget::Source(path1()),
        value: FilterValue::Int(42),
    };
    assert_eq!(numeric_roundtrip(&filter), filter);
}

#[test]
fn test_filter_like_pattern_roundtrips() {
    let filter = Filter::Like {
        field: FieldTarget::Source(path1()),
        pattern: "active%".to_string(),
    };
    assert_eq!(numeric_roundtrip(&filter), filter);
}

#[test]
fn test_filter_in_list_roundtrips() {
    let filter = Filter::In {
        field: FieldTarget::Source(path1()),
        values: vec![
            FilterValue::Int(1),
            FilterValue::Int(2),
            FilterValue::Int(3),
        ],
    };
    assert_eq!(numeric_roundtrip(&filter), filter);
}

#[test]
fn test_filter_not_combinator_roundtrips() {
    let filter = Filter::Not {
        filter: Box::new(Filter::IsNull {
            field: FieldTarget::Source(path1()),
        }),
    };
    assert_eq!(numeric_roundtrip(&filter), filter);
}

#[test]
fn test_filter_and_or_roundtrip() {
    let filter = Filter::And {
        filters: vec![
            Filter::Eq {
                field: FieldTarget::Source(path1()),
                value: FilterValue::Bool(true),
            },
            Filter::Or {
                filters: vec![
                    Filter::Gt {
                        field: FieldTarget::Source(path1()),
                        value: FilterValue::Int(18),
                    },
                    Filter::Lt {
                        field: FieldTarget::Source(path1()),
                        value: FilterValue::Int(65),
                    },
                ],
            },
        ],
    };
    assert_eq!(numeric_roundtrip(&filter), filter);
}

#[test]
fn test_filter_field_eq_value_compare_roundtrip() {
    let filter = Filter::ValueCompare {
        left: FilterValue::FieldRef {
            path: shamir_query_types::read::FieldTarget::Source(path1()),
        },
        cmp: shamir_query_types::filter::ValueCompareOp::Eq,
        right: FilterValue::FieldRef {
            path: shamir_query_types::read::FieldTarget::Output(
                shamir_query_types::read::OutputSlot(0),
            ),
        },
    };
    assert_eq!(numeric_roundtrip(&filter), filter);
}

#[test]
fn test_filter_multi_segment_path_roundtrips_distinctly() {
    // [1, 2] and [2, 1] must not alias; single-segment [3] stays one segment
    // (a literal-key argument is never split).
    let a = Filter::IsNull {
        field: FieldTarget::Source(
            shamir_query_types::read::IdPath::new(vec![
                shamir_query_types::read::FieldId::new(1).unwrap(),
                shamir_query_types::read::FieldId::new(2).unwrap(),
            ])
            .unwrap(),
        ),
    };
    let b = Filter::IsNull {
        field: FieldTarget::Source(
            shamir_query_types::read::IdPath::new(vec![
                shamir_query_types::read::FieldId::new(2).unwrap(),
                shamir_query_types::read::FieldId::new(1).unwrap(),
            ])
            .unwrap(),
        ),
    };
    let c = Filter::IsNull {
        field: FieldTarget::Source(
            shamir_query_types::read::IdPath::new(vec![
                shamir_query_types::read::FieldId::new(3).unwrap(),
            ])
            .unwrap(),
        ),
    };
    assert_ne!(numeric_roundtrip(&a), numeric_roundtrip(&b));
    assert_ne!(numeric_roundtrip(&a), numeric_roundtrip(&c));
    let back = numeric_roundtrip(&c);
    assert_eq!(back, c);
    assert_eq!(
        match back {
            Filter::IsNull { ref field }
                if matches!(field, FieldTarget::Source(path) if path.segments().len() == 1) =>
            1
            _ => panic!("expected IsNull"),
        },
        1
    );
}

// ============================================================================
// Retired named grammar refusal
// ============================================================================

/// The old named wire shape (`{"op":"eq","field":…}` marker maps) must not
/// decode as a numeric `Filter`: numeric maps have unsigned keys and named
/// members are tombstoned.
#[test]
fn test_named_wire_grammar_is_refused() {
    let named = mpack!({
        "op": "eq",
        "field": "status",
        "value": "active"
    });
    let bytes = rmp_serde::to_vec_named(&named).expect("encode legacy named map");
    let decoded: Result<Filter, _> = wire_decode(&bytes);
    assert!(
        decoded.is_err(),
        "the retired named grammar must not decode as a numeric Filter"
    );
    // Even with the named-mode override (used for marker payload trees), a
    // bare named Filter map is not an admitted shape.
    let named_decoded: Result<Filter, _> = with_named_mode(|| wire_decode::<Filter>(&bytes));
    assert!(named_decoded.is_err());
}

/// A numeric `Filter` must not be decoded through the named path either —
/// the two grammars never mix.
#[test]
fn test_numeric_filter_is_not_named_decodable() {
    let filter = Filter::Eq {
        field: FieldTarget::Source(path1()),
        value: FilterValue::String("active".to_string()),
    };
    let bytes = wire_encode(&filter).expect("numeric encode");
    let named_attempt: Result<Filter, _> =
        with_named_mode(|| rmp_serde::from_slice::<Filter>(&bytes));
    assert!(
        named_attempt.is_err(),
        "numeric bytes must not decode through the named path"
    );
    let _ = QueryValue::Null;
}
