use crate::read::{OrderByItem, OrderDirection};
use crate::wire::codec::tests::derive::typed_error_contract::{self, Expected};
use crate::wire::codec::{wire_decode, wire_encode};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct OrderByItemTwin {
    field: Vec<String>,
    #[serde(default)]
    direction: OrderDirection,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    nulls: Option<crate::read::NullsOrder>,
}

// Full item: field id 0, direction id 1, nulls id 2; unit enum variants use numeric indexes.
// 9 bytes; recount 1: map/key (2) + path (3) + direction entry (2) + nulls entry (2) = 9;
// recount 2: 1 header + (1 key + 1 array + 2 string) + (1 key + 1 id) + (1 key + 1 id) = 9.
const ITEM_FULL: &[u8] = &[0x83, 0x00, 0x91, 0xa1, b'x', 0x01, 0x01, 0x02, 0x01];
// Default direction remains present; absent Option nulls is omitted from serialization.
// 7 bytes; recount 1: map/key (2) + path (3) + direction key/id (2) = 7;
// recount 2: 1 header + (1 key + 1 array + 2 string) + (1 key + 1 enum id) = 7.
const ITEM_DEFAULT: &[u8] = &[0x82, 0x00, 0x91, 0xa1, b'x', 0x01, 0x00];
// Both direction and nulls absent; defaults are restored on decode, while direction's index remains 1.
// 5 bytes; recount 1: map/id prefix (2) + one-string path (3); recount 2: 1 header + 1 key + 1 array + 2 string.
const ITEM_ABSENT: &[u8] = &[0x81, 0x00, 0x91, 0xa1, b'x'];
// Missing direction id 1, then present nulls id 2 with null value (None).
// 7 bytes; recount 1: map/key (2) + path (3) + key 2 + nil = 7;
// recount 2: 1 map header + 1 key + 1 array + 2 string + 1 key + 1 nil = 7.
const ITEM_DIRECTION_HOLE_NULL: &[u8] = &[0x82, 0x00, 0x91, 0xa1, b'x', 0x02, 0xc0];
// Canonical re-encoding restores default direction at index 1 and omits nulls at index 2.
// 7 bytes; recount 1: map/key (2) + path (3) + direction key/id (2) = 7;
// recount 2: 1 header + (1 key + 1 array + 2 string) + (1 key + 1 enum id) = 7.
const ITEM_HOLE_CANONICAL: &[u8] = &[0x82, 0x00, 0x91, 0xa1, b'x', 0x01, 0x00];

fn assert_item(value: OrderByItem, twin: OrderByItemTwin, golden: &[u8]) {
    assert_eq!(wire_encode(&value).unwrap(), golden);
    assert_eq!(wire_decode::<OrderByItem>(golden).unwrap(), value);
    let named = rmp_serde::to_vec_named(&value).unwrap();
    assert_eq!(named, rmp_serde::to_vec_named(&twin).unwrap());
    assert_eq!(rmp_serde::from_slice::<OrderByItem>(&named).unwrap(), value);
    let twin_decoded = rmp_serde::from_slice::<OrderByItemTwin>(&named).unwrap();
    assert_eq!(twin_decoded, twin);
    assert_eq!(rmp_serde::to_vec_named(&twin_decoded).unwrap(), named);
}

#[test]
fn order_by_item_full_default_absent_and_index_hole_have_exact_bytes() {
    assert_item(
        OrderByItem {
            field: vec!["x".into()],
            direction: OrderDirection::Desc,
            nulls: Some(crate::read::NullsOrder::Last),
        },
        OrderByItemTwin {
            field: vec!["x".into()],
            direction: OrderDirection::Desc,
            nulls: Some(crate::read::NullsOrder::Last),
        },
        ITEM_FULL,
    );
    assert_item(
        OrderByItem {
            field: vec!["x".into()],
            direction: OrderDirection::Asc,
            nulls: None,
        },
        OrderByItemTwin {
            field: vec!["x".into()],
            direction: OrderDirection::Asc,
            nulls: None,
        },
        ITEM_DEFAULT,
    );
    let absent = wire_decode::<OrderByItem>(ITEM_ABSENT).unwrap();
    let default_item = OrderByItem {
        field: vec!["x".into()],
        direction: OrderDirection::Asc,
        nulls: None,
    };
    assert_eq!(absent, default_item);
    assert_eq!(wire_encode(&absent).unwrap(), ITEM_DEFAULT);

    let hole_decoded = wire_decode::<OrderByItem>(ITEM_DIRECTION_HOLE_NULL).unwrap();
    assert_eq!(hole_decoded, default_item);
    assert_eq!(wire_encode(&hole_decoded).unwrap(), ITEM_HOLE_CANONICAL);
}

fn assert_error(bytes: &[u8], expected: Expected) {
    let error = wire_decode::<OrderByItem>(bytes).expect_err("invalid OrderByItem frame decoded");
    assert!(
        typed_error_contract::matches(&error, expected),
        "{bytes:02x?}: {error:?}, expected {expected:?}"
    );
}

#[test]
fn order_by_item_rejects_unknown_member_and_wrong_member_type() {
    // `field`, `direction`, `nulls` are declared ids 0, 1, 2; id 3 is denied by deny_unknown_fields.
    // 5 bytes; recount 1: header + key 0 + empty path + key 3 + nil = 5;
    // recount 2: 1 + 1 + 1 + 1 + 1 = 5.
    assert_error(&[0x82, 0x00, 0x90, 0x03, 0xc0], Expected::Decode);
    // Wrong field member type: nil cannot decode as FieldPath Vec<String>.
    // 5 bytes; recount 1: map header + key 0 + nil + key 1 + nil = 5;
    // recount 2: 1 header + 2 keys + 2 values = 5.
    assert_error(&[0x82, 0x00, 0xc0, 0x01, 0xc0], Expected::Decode);
}

// Derive anchors: declarations/defaults/skip are read/clause/order_by.rs:36-45;
// FieldPath's Vec<String> shape is read/core/field_path.rs:1-2. Indexed struct keys advance
// through skipped fields (including holes) at wire/codec/indexed_keys.rs:87-102.
