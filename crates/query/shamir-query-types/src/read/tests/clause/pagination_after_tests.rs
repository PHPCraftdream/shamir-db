//! Numeric-wire round-trip and accessor tests for `Pagination::After`.

use crate::read::Pagination;
use crate::wire::codec::{wire_decode, wire_encode};
use crate::write::DVal;
use shamir_types::types::record_id::RecordId;

#[test]
fn after_with_limit_round_trip() {
    let key = vec![DVal::String("alice".to_owned()), DVal::Int(42)];
    let pagination = Pagination::after(key.clone(), Some(10));
    let bytes = wire_encode(&pagination).unwrap();
    assert_eq!(wire_decode::<Pagination>(&bytes).unwrap(), pagination);
    assert_eq!(pagination.keyset().unwrap(), (key.as_slice(), Some(10)));
}

#[test]
fn after_id_remains_separate_and_round_trips() {
    let id = RecordId::try_from_bytes(&[0u8; 16]).unwrap();
    let pagination = Pagination::after_with_id(vec![DVal::Int(20)], Some(3), Some(id));
    assert_eq!(pagination.after_id(), Some(&id));
    assert_eq!(
        wire_decode::<Pagination>(&wire_encode(&pagination).unwrap()).unwrap(),
        pagination
    );
}

#[test]
fn after_literal_dval_tuple_round_trips_numeric_wire() {
    let mut document = shamir_collections::TMap::default();
    document.insert(
        crate::read::FieldId::new(17).unwrap(),
        DVal::Array(vec![DVal::Bool(true), DVal::Binary(vec![1, 2])]),
    );
    let pagination = Pagination::after(vec![DVal::Int(7), DVal::Map(document), DVal::Null], None);
    let bytes = wire_encode(&pagination).unwrap();
    assert_eq!(
        bytes,
        [
            0x81, 0x02, 0x81, 0x00, 0x93, 0x07, 0x81, 0xc4, 0x01, 0x11, 0x92, 0xc3, 0xc4, 0x02,
            0x01, 0x02, 0xc0
        ]
    );
    assert_eq!(wire_decode::<Pagination>(&bytes).unwrap(), pagination);
}

#[test]
fn after_is_not_none() {
    assert!(!Pagination::after(vec![DVal::Int(1)], None).is_none());
}

#[test]
fn keyset_accessor_returns_dval_tuple() {
    let key = vec![DVal::Int(1), DVal::String("second".to_owned())];
    let pagination = Pagination::after(key.clone(), Some(3));
    assert_eq!(pagination.keyset().unwrap(), (key.as_slice(), Some(3)));
    assert!(Pagination::None.keyset().is_none());
}

#[test]
fn dval_named_mode_is_rejected_for_pagination_key() {
    let pagination = Pagination::after(vec![DVal::Int(1)], None);
    assert!(rmp_serde::to_vec_named(&pagination).is_err());
    assert!(rmp_serde::from_slice::<Pagination>(&[
        0x81, 0xa4, b'm', b'o', b'd', b'e', 0xa5, b'A', b'f', b't', b'e', b'r', 0x81, 0xa3, b'k',
        b'e', b'y', 0x91, 0x01
    ])
    .is_err());
}

#[test]
fn after_equality_compares_wire_representation() {
    assert_eq!(
        Pagination::after(vec![DVal::Int(1), DVal::Float(0.0)], None),
        Pagination::after(vec![DVal::Int(1), DVal::Float(0.0)], None)
    );
    assert_ne!(
        Pagination::after(vec![DVal::Int(1), DVal::Float(0.0)], None),
        Pagination::after(vec![DVal::Int(1), DVal::Float(-0.0)], None)
    );
}

#[test]
fn after_rejects_write_and_reflective_extensions_recursively() {
    let executable = DVal::Executable(crate::filter::FilterValue::Array(Vec::new()));
    assert!(wire_encode(&Pagination::after(vec![executable.clone()], None)).is_err());
    assert!(wire_encode(&Pagination::after(
        vec![DVal::Array(vec![executable])],
        None
    ))
    .is_err());

    let reflective = DVal::ReflectiveKey {
        scope: 0,
        field: crate::read::FieldId::new(1).unwrap(),
    };
    assert!(wire_encode(&Pagination::after(vec![reflective.clone()], None)).is_err());
    assert!(wire_encode(&Pagination::after(
        vec![DVal::Map({
            let mut map = shamir_collections::TMap::default();
            map.insert(
                crate::read::FieldId::new(1).unwrap(),
                DVal::Array(vec![reflective]),
            );
            map
        })],
        None
    ))
    .is_err());
}
