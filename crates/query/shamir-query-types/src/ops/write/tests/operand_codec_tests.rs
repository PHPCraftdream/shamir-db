use shamir_types::mpack;

use crate::batch::BatchOp;
use crate::read::FieldId;
use crate::wire::codec::{wire_decode, wire_encode};
use crate::write::{DVal, InsertOp, SetOp, UpdateOp};
use crate::TableRef;

#[test]
fn ordinary_data_and_unknown_nodes_stay_on_the_named_contract() {
    let mut map = shamir_collections::TMap::default();
    map.insert(FieldId::new(1).unwrap(), DVal::String("literal".into()));
    let op = SetOp {
        set: TableRef::new("users"),
        key: DVal::Int(1),
        value: DVal::Map(map),
    };
    assert!(rmp_serde::to_vec_named(&op).is_err());
    assert!(rmp_serde::from_slice::<SetOp>(&[
        0x83, 0xa3, b's', b'e', b't', 0xa5, b'u', b's', b'e', b'r', b's', 0xa3, b'k', b'e', b'y',
        0xa1, b'k', 0xa5, b'v', b'a', b'l', b'u', b'e', 0x01
    ])
    .is_err());
    let bytes = wire_encode(&op).unwrap();
    assert_eq!(wire_decode::<SetOp>(&bytes).unwrap(), op);
}

#[test]
fn numeric_write_slots_roundtrip_contextual_refs_and_literal_ref_maps() {
    let mut key = shamir_collections::TMap::default();
    key.insert(FieldId::new(1).unwrap(), DVal::Int(1));
    let mut value = shamir_collections::TMap::default();
    value.insert(
        FieldId::new(2).unwrap(),
        DVal::Executable(crate::filter::FilterValue::FnCall {
            call: crate::filter::FnCall::complex(
                "strings/lower",
                vec![crate::filter::FilterValue::FieldRef {
                    path: crate::filter::IdPath::new(vec![FieldId::new(3).unwrap()]).unwrap(),
                }],
            ),
        }),
    );
    let op = BatchOp::Set(SetOp {
        set: TableRef::new("users"),
        key: DVal::Map(key),
        value: DVal::Map(value),
    });
    let bytes = wire_encode(&op).unwrap();
    let decoded: BatchOp = wire_decode(&bytes).unwrap();
    assert_eq!(decoded, op);
}

#[test]
fn standalone_ref_in_literal_slot_is_not_mistaken_for_operand() {
    let op = BatchOp::Insert(InsertOp {
        insert_into: TableRef::new("users"),
        values: vec![mpack!({ "$ref": [ "email" ] })],
        records_idmsgpack: Vec::new(),
        select: None,
        on_conflict: None,
    });
    let bytes = wire_encode(&op).unwrap();
    let decoded: BatchOp = wire_decode(&bytes).unwrap();
    assert_eq!(decoded, op);
}

#[test]
fn insert_update_slots_preserve_literal_ref_maps() {
    let row = mpack!({ "literal": { "$ref": [ "email" ] }, "number": 42 });
    let insert = InsertOp {
        insert_into: TableRef::new("users"),
        values: vec![row.clone()],
        records_idmsgpack: Vec::new(),
        select: None,
        on_conflict: None,
    };
    let bytes = rmp_serde::to_vec_named(&insert).unwrap();
    let decoded: InsertOp = rmp_serde::from_slice(&bytes).unwrap();
    assert_eq!(decoded.values, vec![row.clone()]);

    let mut set = shamir_collections::TMap::default();
    let mut literal = shamir_collections::TMap::default();
    literal.insert(FieldId::new(1).unwrap(), DVal::String("email".into()));
    set.insert(FieldId::new(4).unwrap(), DVal::Map(literal));
    let update = UpdateOp {
        update: TableRef::new("users"),
        where_clause: None,
        set: DVal::Map(set),
        select: None,
        expected_version: None,
    };
    let bytes = wire_encode(&BatchOp::Update(update.clone())).unwrap();
    let decoded: BatchOp = wire_decode(&bytes).unwrap();
    let BatchOp::Update(decoded) = decoded else {
        panic!("wire decode changed the write op variant");
    };
    assert_eq!(decoded.set, update.set);
    let reflective = DVal::ReflectiveKey {
        scope: 1,
        field: FieldId::new(1).unwrap(),
    };
    let mut nested = shamir_collections::TMap::default();
    nested.insert(
        FieldId::new(1).unwrap(),
        DVal::Array(vec![reflective.clone()]),
    );
    let invalid = SetOp {
        set: TableRef::new("users"),
        key: DVal::Int(1),
        value: DVal::Map(nested),
    };
    assert!(wire_encode(&invalid).is_err());

    let mut invalid_key = shamir_collections::TMap::default();
    invalid_key.insert(FieldId::new(1).unwrap(), reflective.clone());
    assert!(wire_encode(&SetOp {
        set: TableRef::new("users"),
        key: DVal::Map(invalid_key),
        value: DVal::Int(1),
    })
    .is_err());

    let mut update_set = shamir_collections::TMap::default();
    update_set.insert(FieldId::new(1).unwrap(), reflective);
    let invalid_update = UpdateOp {
        update: TableRef::new("users"),
        where_clause: None,
        set: DVal::Map(update_set),
        select: None,
        expected_version: None,
    };
    assert!(wire_encode(&BatchOp::Update(invalid_update)).is_err());

    // Literal scalar RecordKey values remain legal in SetOp's key slot.
    let literal_key = SetOp {
        set: TableRef::new("users"),
        key: DVal::Int(7),
        value: DVal::String("literal".into()),
    };
    assert_eq!(
        wire_decode::<SetOp>(&wire_encode(&literal_key).unwrap()).unwrap(),
        literal_key
    );
}
