//! RU8 (RV-TYPES-2EB39DFD) acceptance 8 — numeric successor.
//!
//! The named grammar pre-interned output alias labels (`pre_intern_select_keys`)
//! so a HAVING on a new alias at the interner quota cap surfaced the typed
//! `interner_quota_exceeded` error. On the field-id grammar there is nothing
//! to pre-intern: output slots are numeric and default labels derive from
//! the registered spelling of the referenced field id. The acceptance intent
//! survives as REFUSAL behaviour: label derivation must fail with a coded
//! validation error when a select field id has no registered spelling, and
//! must succeed (slot-keyed) when it does — never inventing a label from the
//! slot number.

use crate::query::read::aggregation::group_projection::select_output_keys;
use crate::query::read::Select;
use shamir_query_types::read::{FieldId, FieldTarget, IdPath, OutputSlot, SelectItem};
use shamir_storage::error::DbError;
use shamir_types::core::interner::Interner;
use shamir_types::mpack;
use shamir_types::types::value::QueryValue;

#[test]
fn downstream_mpack_negative_object_values() {
    let objects = [
        mpack!({
            "first": -1,
            "middle": -2.5,
            "last": -3,
            "nested": {
                "first": -4.5,
                "middle": -4,
                "last": -4.5
            }
        }),
        mpack!({
            "first": -1.5,
            "middle": -2,
            "last": -3.5,
            "nested": {
                "first": -4,
                "middle": -4.5,
                "last": -5
            }
        }),
    ];
    let final_values = [
        mpack!({
            "other": true,
            "last": -7
        }),
        mpack!({
            "other": true,
            "last": -7.5
        }),
    ];
    for (index, object) in final_values.iter().enumerate() {
        let expected = if index < 1 {
            QueryValue::Int(-7)
        } else {
            QueryValue::F64(-7.5)
        };
        assert_eq!(object.get_path("last"), Some(&expected));
    }
    for (index, object) in objects.iter().enumerate() {
        let expected = if index < 1 {
            [
                QueryValue::Int(-1),
                QueryValue::F64(-2.5),
                QueryValue::Int(-3),
                QueryValue::F64(-4.5),
                QueryValue::Int(-4),
                QueryValue::F64(-4.5),
            ]
        } else {
            [
                QueryValue::F64(-1.5),
                QueryValue::Int(-2),
                QueryValue::F64(-3.5),
                QueryValue::Int(-4),
                QueryValue::F64(-4.5),
                QueryValue::Int(-5),
            ]
        };
        for (path, value) in [
            "first",
            "middle",
            "last",
            "nested.first",
            "nested.middle",
            "nested.last",
        ]
        .iter()
        .zip(expected.iter())
        {
            assert_eq!(object.get_path(path), Some(value));
        }
    }
}

/// A select item referencing `value` (registered) with output slot 0.
fn select_with_registered_value() -> Select {
    Select {
        items: vec![SelectItem::Field {
            path: FieldTarget::Source(IdPath::new(vec![FieldId::new(1).unwrap()]).unwrap()),
            alias: OutputSlot(0),
        }],
        distinct: false,
    }
}

/// A select item referencing an id with NO registered spelling in this
/// interner's dictionary — label derivation must refuse, not invent.
fn select_with_unregistered_field() -> Select {
    Select {
        items: vec![SelectItem::Field {
            path: FieldTarget::Source(IdPath::new(vec![FieldId::new(u64::MAX).unwrap()]).unwrap()),
            alias: OutputSlot(0),
        }],
        distinct: false,
    }
}

#[test]
fn rv_types_2eb39dfd_label_derivation_refuses_unregistered_field_id() {
    let interner = Interner::new();
    let err = select_output_keys(&select_with_unregistered_field(), &interner)
        .expect_err("unregistered field id must refuse label derivation");
    assert!(matches!(err, DbError::Validation(code) if code.contains("field_not_registered")));
}

#[test]
fn rv_types_2eb39dfd_label_derivation_keys_registered_field_by_slot() {
    let interner = Interner::new();
    // Register the spelling for field id 1 used by `select_with_registered_value`.
    interner
        .touch_ind("value")
        .expect("register test field spelling");
    let keys = select_output_keys(&select_with_registered_value(), &interner)
        .expect("registered field id derives its label");
    assert_eq!(keys.get(&0u64).map(String::as_str), Some("value"));
}
