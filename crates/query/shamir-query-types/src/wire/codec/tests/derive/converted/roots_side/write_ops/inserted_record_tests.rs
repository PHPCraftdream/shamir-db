use crate::wire::codec::{is_wire_mode, wire_decode, wire_encode};
use crate::write::InsertedRecord;
use shamir_collections::TMap;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::QueryValue;

fn record(fields: TMap<String, QueryValue>) -> InsertedRecord {
    InsertedRecord {
        id: None,
        fields: QueryValue::Map(fields),
    }
}

#[test]
fn inserted_record_is_a_data_terminal_with_identical_numeric_and_named_bytes() {
    // MAP WITHOUT id: the serializer emits the sorted field map verbatim.
    // The SNAPSHOT VERDICT IS `named` (hand-written serde impl; the scanner
    // reason says "deserializes as a bare QueryValue") — and the Rust source
    // (`inserted_record.rs`) has NO wire-mode branch: the bytes are the SAME
    // in both modes, so there is no distinct numeric form to invent and the
    // round trip is pinned instead.
    // 7 bytes; recount 1: 1 header + (2 + 1) + (2 + 1) = 7; recount 2:
    // [82] + [a1"a" 01] + [a1"b" 02].
    let mut fields = TMap::default();
    fields.insert("a".to_string(), QueryValue::Int(1));
    fields.insert("b".to_string(), QueryValue::Int(2));
    let value = record(fields);
    let golden: &[u8] = &[0x82, 0xa1, b'a', 0x01, 0xa1, b'b', 0x02];
    assert_eq!(wire_encode(&value).unwrap(), golden);
    assert_eq!(rmp_serde::to_vec_named(&value).unwrap(), golden);
    assert_eq!(golden.len(), 7);
    let decoded = wire_decode::<InsertedRecord>(golden).unwrap();
    // The id field is INJECTED on serialize only: deserialize always yields
    // `id: None` and the fields map — the round trip is exact.
    assert_eq!(decoded, value);
    assert_eq!(decoded.id, None);
    assert_eq!(wire_encode(&decoded).unwrap(), golden);

    // NON-MAP WITHOUT id: the value itself is the frame.
    // 1 byte; recount: the bare fixint IS the whole frame.
    let scalar = InsertedRecord {
        id: None,
        fields: QueryValue::Int(1),
    };
    assert_eq!(wire_encode(&scalar).unwrap(), &[0x01]);
    assert_eq!(rmp_serde::to_vec_named(&scalar).unwrap(), &[0x01]);
    assert_eq!(wire_decode::<InsertedRecord>(&[0x01]).unwrap(), scalar);

    // `$`-SLOT KEY: data terminal, the key travels verbatim in both modes.
    // 5 bytes; recount 1: 1 header + (3 + 1) = 5; recount 2: [81] + [a2"$x" 01].
    let mut dollar = TMap::default();
    dollar.insert("$x".to_string(), QueryValue::Int(1));
    let dollar_value = record(dollar);
    let dollar_golden: &[u8] = &[0x81, 0xa2, 0x24, b'x', 0x01];
    assert_eq!(wire_encode(&dollar_value).unwrap(), dollar_golden);
    assert_eq!(
        rmp_serde::to_vec_named(&dollar_value).unwrap(),
        dollar_golden
    );
    assert_eq!(
        wire_decode::<InsertedRecord>(dollar_golden).unwrap(),
        dollar_value
    );
    assert!(!is_wire_mode());
}

#[test]
fn inserted_record_id_injection_is_serialize_only_and_sorted() {
    // With `id: Some`, `_id` is injected in sorted-key position; the bytes
    // are again identical in both modes (no wire branch in the impl). The
    // id STRING comes from the base58 of the record id, so the exact value
    // is asserted through the mode-equality and sorted-prefix oracles
    // instead of a hand-derived literal.
    let with_id = InsertedRecord {
        id: Some(RecordId::system("ro1d")),
        fields: QueryValue::Map({
            let mut map = TMap::default();
            map.insert("a".to_string(), QueryValue::Int(1));
            map
        }),
    };
    let wire = wire_encode(&with_id).unwrap();
    assert_eq!(wire, rmp_serde::to_vec_named(&with_id).unwrap());
    // "_id" (0x5f..) sorts BEFORE "a" (0x61): {a"_id": ..., a"a": 1}.
    assert_eq!(wire[0], 0x82);
    assert_eq!(&wire[1..5], &[0xa3, b'_', b'i', b'd']);
    // The decoded value has NO id: `_id` lands in the fields map.
    let decoded = wire_decode::<InsertedRecord>(&wire).unwrap();
    assert_eq!(decoded.id, None);
    assert_eq!(
        decoded.get_value_owned("_id"),
        Some(QueryValue::Str(RecordId::system("ro1d").to_string()))
    );

    // Non-map with id: {_id: ..., _value: 1} in sorted order.
    let value_case = InsertedRecord {
        id: Some(RecordId::system("ro1d")),
        fields: QueryValue::Int(1),
    };
    let wire_case = wire_encode(&value_case).unwrap();
    assert_eq!(wire_case, rmp_serde::to_vec_named(&value_case).unwrap());
    assert_eq!(wire_case[0], 0x82);
    assert_eq!(&wire_case[1..5], &[0xa3, b'_', b'i', b'd']);
    assert_eq!(*wire_case.last().unwrap(), 0x01);
    // "_id" sorts BEFORE "_value"; the fixed-length id string sits between.
    let value_key = [0xa6u8, b'_', b'v', b'a', b'l', b'u', b'e'];
    assert!(wire_case.windows(7).any(|w| w == value_key));
    // Decode turns {_id, _value} into an ORDINARY map (bare QueryValue).
    let decoded_case = wire_decode::<InsertedRecord>(&wire_case).unwrap();
    assert_eq!(decoded_case.id, None);
    assert_eq!(
        decoded_case.get_value_owned("_value"),
        Some(QueryValue::Int(1))
    );
    assert!(!is_wire_mode());
}
