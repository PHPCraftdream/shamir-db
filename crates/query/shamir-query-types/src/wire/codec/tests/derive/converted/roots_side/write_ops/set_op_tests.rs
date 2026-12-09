use crate::wire::codec::tests::derive::typed_error_contract::{self, Expected};
use crate::wire::codec::{is_wire_mode, wire_decode, wire_encode};
use crate::write::SetOp;
use crate::TableRef;
use shamir_collections::TMap;
use shamir_types::types::value::QueryValue;

/// The numeric-vector scalar sample (`numeric_vectors.json` `setop-plain`):
/// `set: "users"` with a SCALAR `key: "k"` and a plain `QueryValue` MAP
/// value with a STRING key (`{"qty": 1}`). `QueryValue` is a data terminal
/// whose map keys stay STRINGS in the numeric form (`WIRE_BODY_CODEC.md`).
/// 18 bytes; recount 1: 1 header + 7 + 3 + 7 = 18; recount 2:
/// [00 + a5"users" = 7] + [01 + a1"k" = 3] + [02 + 81 a3"qty" 01 = 7].
const SET_PLAIN: &[u8] = &[
    0x83, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x01, 0xa1, b'k', 0x02, 0x81, 0xa3, b'q', b't',
    b'y', 0x01,
];

/// The R-O2 map/map control (NOT in the JSON vector list): `set: "users"`
/// while `key` AND `value` are plain `QueryValue` MAPs with STRING keys
/// (`{"id": 1}` / `{"qty": 1}`) — no scalar plain controls there.
/// 21 bytes; recount 1: 1 header + 7 + 6 + 7 = 21; recount 2:
/// [00 + a5"users" = 7] + [01 + 81 a2"id" 01 = 6] + [02 + 81 a3"qty" 01 = 7].
const SET_MAP_PLAIN: &[u8] = &[
    0x83, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x01, 0x81, 0xa2, b'i', b'd', 0x01, 0x02, 0x81,
    0xa3, b'q', b't', b'y', 0x01,
];

/// The R-O2 data-slot twin: `key` and `value` are maps whose keys start with
/// `$` (data-slot literals) — the bytes are the plain map bytes, `$` keys
/// round-trip VERBATIM because `QueryValue` is a data terminal (operand
/// classification is a registry matter, not pinned here).
/// 20 bytes; recount 1: 1 header + 7 + 6 + 6 = 20; recount 2:
/// [00 + a5"users" = 7] + [01 + 81 a2"$x" 01 = 6] + [02 + 81 a2"$y" 02 = 6].
const SET_DOLLAR: &[u8] = &[
    0x83, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x01, 0x81, 0xa2, 0x24, b'x', 0x01, 0x02, 0x81,
    0xa2, 0x24, b'y', 0x02,
];

fn set_plain() -> SetOp {
    SetOp {
        set: TableRef::new("users"),
        key: QueryValue::Str("k".into()),
        value: QueryValue::Map({
            let mut value = TMap::default();
            value.insert("qty".to_string(), QueryValue::Int(1));
            value
        }),
    }
}

fn set_map_plain() -> SetOp {
    let mut key = TMap::default();
    key.insert("id".to_string(), QueryValue::Int(1));
    let mut value = TMap::default();
    value.insert("qty".to_string(), QueryValue::Int(1));
    SetOp {
        set: TableRef::new("users"),
        key: QueryValue::Map(key),
        value: QueryValue::Map(value),
    }
}

fn set_dollar() -> SetOp {
    let mut key = TMap::default();
    key.insert("$x".to_string(), QueryValue::Int(1));
    let mut value = TMap::default();
    value.insert("$y".to_string(), QueryValue::Int(2));
    SetOp {
        set: TableRef::new("users"),
        key: QueryValue::Map(key),
        value: QueryValue::Map(value),
    }
}

#[test]
fn set_op_exact_numeric_bytes_and_plain_map_data_terminal() {
    let cases = [
        (set_plain(), SET_PLAIN, 18),
        (set_map_plain(), SET_MAP_PLAIN, 21),
        (set_dollar(), SET_DOLLAR, 20),
    ];
    assert_eq!(cases.len(), 3);
    for (value, golden, len) in cases {
        assert_eq!(wire_encode(&value).unwrap(), golden);
        assert_eq!(golden.len(), len);
        assert_eq!(wire_decode::<SetOp>(golden).unwrap(), value);
        // Named behaviour untouched: the named form round-trips and keeps
        // its string keys.
        let named = rmp_serde::to_vec_named(&value).unwrap();
        assert_eq!(rmp_serde::from_slice::<SetOp>(&named).unwrap(), value);
        assert!(!is_wire_mode());
    }
    // The `$` keys are ordinary string data in BOTH modes: the named form
    // carries the verbatim `$x` map-key bytes too.
    let named_dollar = rmp_serde::to_vec_named(&set_dollar()).unwrap();
    assert!(named_dollar
        .windows(4)
        .any(|w| w == [0xa2, 0x24, b'x', 0x01]));
    // Twin proof: the numeric bytes carry exactly the three declaration ids
    // 0/1/2 — scalar sample id bytes at offsets 1 / 8 / 11, map/map sample
    // id bytes at offsets 1 / 8 / 14.
    assert_eq!(SET_PLAIN[0], 0x83);
    assert_eq!(SET_PLAIN[1], 0x00);
    assert_eq!(SET_PLAIN[8], 0x01);
    assert_eq!(SET_PLAIN[11], 0x02);
    assert_eq!(SET_MAP_PLAIN[1], 0x00);
    assert_eq!(SET_MAP_PLAIN[8], 0x01);
    assert_eq!(SET_MAP_PLAIN[14], 0x02);
}
fn assert_rejected(bytes: &[u8], expected: Expected) {
    let error = wire_decode::<SetOp>(bytes).expect_err("invalid frame unexpectedly decoded");
    assert!(
        typed_error_contract::matches(&error, expected),
        "{bytes:02x?} gave {error:?}, expected {expected:?}"
    );
    assert!(!is_wire_mode(), "wire mode must be restored after errors");
}

#[test]
fn set_op_rejects_frames_with_derived_decode_classes() {
    // Unknown member: declared ids are 0 set, 1 key, 2 value — id 3 is
    // UNDECLARED and the struct is deny_unknown_fields -> Decode. The frame
    // starts from the COMPLETE valid scalar-backed sample and only appends
    // the undeclared `{3: nil}` pair (header grows 0x83 -> 0x84):
    // 84 00 a5"users" 01 a1"k" 02 81 a3"qty" 01 03 c0 = 20 bytes.
    let unknown: &[u8] = &[&[0x84u8][..], &SET_PLAIN[1..], &[0x03, 0xc0][..]].concat();
    assert_eq!(unknown.len(), 20);
    assert_rejected(unknown, Expected::Decode);
    // Wrong member type: bool where the TableRef (id 0) is expected. Every
    // EARLIER-ordered member is valid: the map visits {1: key, 2: value}
    // first and the malformed id-0 bool LAST, so the failure is the wire
    // TableRef visitor `visit_bool` -> the shared invalid-shape message
    // (ops/table_ref.rs lines 177-179) -> InvalidShape. 13 bytes;
    // recount: 1 header + (01+a1"k" = 3) + (02+81+a3"qty"+01 = 7) + (00+c3 = 2) = 13.
    assert_rejected(
        &[
            0x83, 0x01, 0xa1, b'k', 0x02, 0x81, 0xa3, b'q', b't', b'y', 0x01, 0x00, 0xc3,
        ],
        Expected::InvalidShape,
    );
    // Trailing bytes after a valid frame -> Decode (codec/entry.rs).
    let mut trailing = SET_PLAIN.to_vec();
    trailing.push(0xff);
    assert_rejected(&trailing, Expected::Decode);
    // A scalar where the struct map is expected -> Decode
    // (ddl_side/field_rule_tests.rs lines 589-590).
    assert_rejected(&[0xc0], Expected::Decode);
    assert_rejected(&[0x00], Expected::Decode);
}
