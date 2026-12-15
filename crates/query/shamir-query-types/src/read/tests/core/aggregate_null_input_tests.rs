//! Aggregate input presence on the MessagePack wire.

use crate::filter::FilterValue;
use crate::read::{AggFunc, AggregateField, FieldId, IdPath, SelectItem};

#[test]
fn literal_null_decodes_as_filter_value() {
    // MessagePack nil is the independent wire oracle for literal NULL.
    assert_eq!(
        rmp_serde::from_slice::<FilterValue>(&[0xc0]).unwrap(),
        FilterValue::Null,
    );
    assert_eq!(rmp_serde::to_vec_named(&FilterValue::Null).unwrap(), [0xc0]);
}

#[test]
fn aggregate_input_states_roundtrip_msgpack() {
    for input in [
        None,
        Some(FilterValue::Null),
        Some(FilterValue::field_ref(
            IdPath::new(vec![FieldId::new(1).unwrap()]).unwrap(),
        )),
    ] {
        for item in [
            SelectItem::Aggregate {
                func: AggFunc::Count,
                field: AggregateField::Field(IdPath::new(vec![FieldId::new(1).unwrap()]).unwrap()),
                input: input.clone(),
                alias: None,
                distinct: false,
            },
            SelectItem::AggregateFn {
                name: "median".into(),
                field: AggregateField::Field(IdPath::new(vec![FieldId::new(1).unwrap()]).unwrap()),
                input: input.clone(),
                args: Vec::new(),
                alias: None,
                distinct: false,
            },
        ] {
            let bytes = rmp_serde::to_vec_named(&item).unwrap();
            let decoded: SelectItem = rmp_serde::from_slice(&bytes).unwrap();
            assert_eq!(decoded, item);
        }
    }
}
