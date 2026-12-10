use crate::read::QueryRecord;
use crate::wire::codec::tests::derive::typed_error_contract::{self, Expected};
use crate::wire::codec::{wire_decode, wire_encode};
use crate::write::InsertedRecord;
use serde_bytes::ByteBuf;
use shamir_collections::TMap;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::QueryValue;

#[test]
fn query_record_direct_values_have_exact_numeric_and_named_bytes() {
    let mut map = TMap::default();
    map.insert("a".to_string(), QueryValue::Int(1));
    let cases: [(QueryRecord, &[u8]); 6] = [
        (QueryRecord::Direct(QueryValue::Int(7)), &[0x07]),
        (QueryRecord::Direct(QueryValue::Null), &[0xc0]),
        (
            QueryRecord::Direct(QueryValue::Str("x".into())),
            &[0xa1, b'x'],
        ),
        (
            QueryRecord::Direct(QueryValue::F64(2.0)),
            &[0xcb, 0x40, 0, 0, 0, 0, 0, 0, 0],
        ),
        (
            QueryRecord::Direct(QueryValue::List(vec![QueryValue::Null])),
            &[0x91, 0xc0],
        ),
        (
            QueryRecord::Direct(QueryValue::Map(map)),
            &[0x81, 0xa1, b'a', 0x01],
        ),
    ];
    for (value, golden) in cases {
        assert_eq!(wire_encode(&value).unwrap(), golden);
        assert_eq!(wire_decode::<QueryRecord>(golden).unwrap(), value);
        assert_eq!(rmp_serde::to_vec_named(&value).unwrap(), golden);
        let named_bytes = rmp_serde::to_vec_named(&value).unwrap();
        assert_eq!(
            rmp_serde::from_slice::<QueryRecord>(&named_bytes).unwrap(),
            value
        );
    }
}

#[test]
fn query_record_bin_slots_distinguish_id_bytes_from_direct_bin() {
    let id_bytes = QueryRecord::IdBytes(ByteBuf::from(vec![1, 2]));
    let golden = [0xc4, 0x02, 0x01, 0x02];
    assert_eq!(wire_encode(&id_bytes).unwrap(), golden);
    assert_eq!(wire_decode::<QueryRecord>(&golden).unwrap(), id_bytes);
    assert_eq!(rmp_serde::to_vec_named(&id_bytes).unwrap(), golden);
    assert_eq!(
        rmp_serde::from_slice::<QueryRecord>(&golden).unwrap(),
        id_bytes
    );

    let direct_bin = QueryRecord::Direct(QueryValue::Bin(vec![1, 2]));
    assert_eq!(wire_encode(&direct_bin).unwrap(), golden);
    assert_ne!(wire_decode::<QueryRecord>(&golden).unwrap(), direct_bin);
    assert_eq!(
        wire_decode::<QueryRecord>(&golden).unwrap(),
        QueryRecord::IdBytes(ByteBuf::from(vec![1, 2]))
    );
}

#[test]
fn query_record_inserted_records_pin_id_projection_bytes() {
    let mut fields = TMap::default();
    fields.insert("b".to_string(), QueryValue::Int(7));
    let without_id = QueryRecord::Inserted(InsertedRecord {
        id: None,
        fields: QueryValue::Map(fields.clone()),
    });
    let no_id_bytes = [0x81, 0xa1, b'b', 0x07];
    assert_eq!(wire_encode(&without_id).unwrap(), no_id_bytes);
    assert_eq!(
        wire_decode::<QueryRecord>(&no_id_bytes).unwrap(),
        without_id
    );
    assert_eq!(rmp_serde::to_vec_named(&without_id).unwrap(), no_id_bytes);
    let named = rmp_serde::to_vec_named(&without_id).unwrap();
    assert_eq!(
        rmp_serde::from_slice::<QueryRecord>(&named).unwrap(),
        without_id
    );

    let id = RecordId::try_from_bytes(&[0; 16]).unwrap();
    let with_id = QueryRecord::Inserted(InsertedRecord {
        id: Some(id),
        fields: QueryValue::Map(fields),
    });
    let mut with_id_bytes = vec![0x82, 0xa3, b'_', b'i', b'd', 0xb0];
    with_id_bytes.extend_from_slice(&[b'1'; 16]);
    with_id_bytes.extend_from_slice(&[0xa1, b'b', 0x07]);
    assert_eq!(with_id_bytes.len(), 25);
    assert_eq!(wire_encode(&with_id).unwrap(), with_id_bytes);
    let decoded_fields = QueryRecord::Inserted(InsertedRecord {
        id: None,
        fields: {
            let mut values = TMap::default();
            values.insert("_id".to_string(), QueryValue::Str("1".repeat(16)));
            values.insert("b".to_string(), QueryValue::Int(7));
            QueryValue::Map(values)
        },
    });
    assert_eq!(
        wire_decode::<QueryRecord>(&with_id_bytes).unwrap(),
        decoded_fields
    );
}

#[test]
fn query_record_rejects_non_finite_values_and_trailing_bytes() {
    let nan = [0xcb, 0x7f, 0xf8, 0, 0, 0, 0, 0, 0];
    let error = wire_decode::<QueryRecord>(&nan).expect_err("NaN decoded");
    assert!(
        typed_error_contract::matches(&error, Expected::Decode),
        "{error:?}"
    );
    let error = wire_decode::<QueryRecord>(&[0x07, 0x07]).expect_err("trailing bytes decoded");
    assert!(
        typed_error_contract::matches(&error, Expected::Decode),
        "{error:?}"
    );
}
