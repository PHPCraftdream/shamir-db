//! Strict numeric-wire tests for the byte-backed `InsertOp` representation.

use serde_bytes::ByteBuf;
use shamir_types::mpack;

use crate::read::{FieldId, IdPath};
use crate::wire::codec::{wire_decode, wire_encode};
use crate::write::{ConflictAction, InsertConflict, InsertOp};
use crate::TableRef;

fn table_ref() -> TableRef {
    TableRef::new("users")
}

#[test]
fn insert_op_numeric_wire_roundtrips_storage_record_bin() {
    // A single id-keyed storage map: field id 1 -> integer 7. The map key
    // is a MessagePack BIN byte string containing field id 1.
    let raw_record = vec![0x81, 0xc4, 0x01, 0x01, 0x07];
    assert_eq!(raw_record.len(), 5);
    let op = InsertOp {
        insert_into: table_ref(),
        records_idmsgpack: vec![ByteBuf::from(raw_record.clone())],
        select: None,
        on_conflict: None,
    };

    let bytes = wire_encode(&op).unwrap();
    assert_eq!(
        bytes,
        [
            0x82, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x02, 0x91, 0xc4, 0x05, 0x81, 0xc4,
            0x01, 0x01, 0x07
        ]
    );
    let back: InsertOp = wire_decode(&bytes).unwrap();
    assert_eq!(op, back);
    assert_eq!(wire_encode(&back).unwrap(), bytes);
    assert_eq!(back.records_idmsgpack[0].as_ref(), raw_record.as_slice());
}

#[test]
fn insert_op_records_member_requires_bin_not_array_of_bytes() {
    // Member 2 is a nested array of BIN byte strings, not a BIN row.
    let bytes = [0x83, 0x00, 0xa1, b't', 0x02, 0x91, 0x91, 0xc4, 0x01, 0x07];
    assert!(wire_decode::<InsertOp>(&bytes).is_err());
}

#[test]
fn insert_op_encode_refuses_invalid_records() {
    let invalid_records: [&[u8]; 2] = [
        &[0x81, 0xc4, 0x01, 0x00, 0x07], // zero field id
        &[0xc7, 0x01, 0x00, 0x00],       // EXT marker
    ];
    for record in invalid_records {
        let op = InsertOp {
            insert_into: table_ref(),
            records_idmsgpack: vec![ByteBuf::from(record)],
            select: None,
            on_conflict: None,
        };
        assert!(wire_encode(&op).is_err());
    }
}

#[test]
fn insert_op_records_member_requires_bin_not_string() {
    let bytes = [
        0x82, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x02, 0x91, 0xa1, b'x',
    ];
    assert!(wire_decode::<InsertOp>(&bytes).is_err());
}

#[test]
fn insert_op_record_bin_must_contain_exactly_one_value() {
    // BIN contains two concatenated valid scalar MessagePack values.
    let bytes = [
        0x82, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x02, 0x91, 0xc4, 0x02, 0x01, 0x07,
    ];
    assert!(wire_decode::<InsertOp>(&bytes).is_err());
}

#[test]
fn insert_op_tombstone_member_one_is_refused() {
    // Member 0 is insert_into; member 1 is intentionally tombstoned.
    let bytes = wire_encode(&mpack!({
        0: "users",
        1: []
    }))
    .unwrap();
    assert!(wire_decode::<InsertOp>(&bytes).is_err());
}

#[test]
fn insert_op_record_maps_require_canonical_bin_field_keys_at_every_level() {
    let invalid_records: [&[u8]; 3] = [
        &[0x81, 0xc4, 0x01, 0x00, 0x07],       // zero field id
        &[0x81, 0xc4, 0x02, 0x01, 0x00, 0x07], // noncanonical width
        &[0x81, 0xc4, 0x01, 0x01, 0x91, 0x81, 0xa1, b'x', 0x01], // nested array/map
    ];
    for record in invalid_records {
        let mut bytes = vec![0x82, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x02, 0x91];
        bytes.push(0xc4);
        bytes.push(u8::try_from(record.len()).unwrap());
        bytes.extend_from_slice(record);
        assert!(wire_decode::<InsertOp>(&bytes).is_err());
    }
}

#[test]
fn insert_op_record_map_accepts_canonical_two_byte_field_key_through_arrays() {
    // Array root -> map -> BIN field id 256 (little-endian 0x0100) -> scalar.
    let record = [0x91, 0x81, 0xc4, 0x02, 0x00, 0x01, 0x07];
    let mut bytes = vec![0x82, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x02, 0x91];
    bytes.extend_from_slice(&[0xc4, u8::try_from(record.len()).unwrap()]);
    bytes.extend_from_slice(&record);
    assert!(wire_decode::<InsertOp>(&bytes).is_ok());
}

#[test]
fn insert_op_record_allows_scalar_bin_and_array_roots() {
    // Root scalar BIN (containing one scalar), then root array of a scalar.
    for record in [&[0xc4, 0x01, 0x07][..], &[0x91, 0x07][..]] {
        let mut bytes = vec![0x82, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x02, 0x91];
        bytes.extend_from_slice(&[0xc4, u8::try_from(record.len()).unwrap()]);
        bytes.extend_from_slice(record);
        assert!(wire_decode::<InsertOp>(&bytes).is_ok());
    }
}

#[test]
fn insert_op_on_conflict_roundtrips_numeric_wire() {
    let op = InsertOp {
        insert_into: table_ref(),
        records_idmsgpack: Vec::new(),
        select: None,
        on_conflict: Some(InsertConflict {
            target: vec![IdPath::new(vec![FieldId::new(1).unwrap()]).unwrap()],
            action: ConflictAction::Select,
        }),
    };
    let bytes = wire_encode(&op).unwrap();
    let back: InsertOp = wire_decode(&bytes).unwrap();
    assert_eq!(op, back);
    assert_eq!(back.on_conflict.unwrap().action, ConflictAction::Select);
}

#[test]
fn insert_op_named_wire_is_not_a_strict_entry_point() {
    let named = rmp_serde::to_vec_named(&mpack!({
        "insert_into": "users",
        "values": []
    }))
    .unwrap();
    assert!(wire_decode::<InsertOp>(&named).is_err());
}
