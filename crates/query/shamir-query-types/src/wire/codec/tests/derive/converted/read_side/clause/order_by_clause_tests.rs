use crate::read::{OrderBy, OrderByItem, OrderDirection};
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct OrderByTwin {
    items: Vec<OrderByItemTwin>,
}

// Empty OrderBy has one struct member, id 0, containing an empty items vector.
// 3 bytes; recount 1: map/id prefix (2) + empty array (1); recount 2: header + key + array = 3.
const ORDER_EMPTY: &[u8] = &[0x81, 0x00, 0x90];
// Two items: asc(x), desc(y), each retaining numeric enum indexes.
// 17 bytes; recount 1: outer map/id/array (3) + item bytes (7+7) = 17;
// recount 2: outer 3 + each item (1 header + 1 key + 3 path + 1 key + 1 enum id) = 17.
const ORDER_TWO_ITEMS: &[u8] = &[
    0x81, 0x00, 0x92, 0x82, 0x00, 0x91, 0xa1, b'x', 0x01, 0x00, 0x82, 0x00, 0x91, 0xa1, b'y', 0x01,
    0x01,
];

#[test]
fn order_by_empty_and_two_items_have_exact_numeric_and_named_bytes() {
    let empty = OrderBy { items: vec![] };
    let empty_twin = OrderByTwin { items: vec![] };
    assert_eq!(wire_encode(&empty).unwrap(), ORDER_EMPTY);
    assert_eq!(wire_decode::<OrderBy>(ORDER_EMPTY).unwrap(), empty);
    let empty_named = rmp_serde::to_vec_named(&empty).unwrap();
    assert_eq!(empty_named, rmp_serde::to_vec_named(&empty_twin).unwrap());
    assert_eq!(
        rmp_serde::from_slice::<OrderBy>(&empty_named).unwrap(),
        empty
    );
    assert_eq!(
        rmp_serde::from_slice::<OrderByTwin>(&empty_named).unwrap(),
        empty_twin
    );

    let two = OrderBy {
        items: vec![OrderByItem::asc("x"), OrderByItem::desc("y")],
    };
    let two_twin = OrderByTwin {
        items: vec![
            OrderByItemTwin {
                field: vec!["x".into()],
                direction: OrderDirection::Asc,
                nulls: None,
            },
            OrderByItemTwin {
                field: vec!["y".into()],
                direction: OrderDirection::Desc,
                nulls: None,
            },
        ],
    };
    assert_eq!(wire_encode(&two).unwrap(), ORDER_TWO_ITEMS);
    assert_eq!(
        wire_decode::<OrderBy>(ORDER_TWO_ITEMS).unwrap(),
        two
    );
    assert!(
        wire_decode::<OrderBy>(&[
            0x81, 0x00, 0x91, 0x81, 0x00, 0x91, 0xa1, b'x', 0x01, 0x00,
        ])
        .is_err()
    );
    let two_named = rmp_serde::to_vec_named(&two).unwrap();
    assert_eq!(two_named, rmp_serde::to_vec_named(&two_twin).unwrap());
    assert_eq!(rmp_serde::from_slice::<OrderBy>(&two_named).unwrap(), two);
    assert_eq!(
        rmp_serde::from_slice::<OrderByTwin>(&two_named).unwrap(),
        two_twin
    );
}

#[test]
fn order_by_rejects_unknown_member_after_valid_items() {
    // Valid `items` id 0 (empty array), followed by unknown id 1; unknown fields are denied.
    // 5 bytes; recount: map header + id 0 + empty array + id 1 + nil.
    let bytes = [0x82, 0x00, 0x90, 0x01, 0xc0];
    let error = wire_decode::<OrderBy>(&bytes).expect_err("unknown OrderBy member decoded");
    assert!(
        typed_error_contract::matches(&error, Expected::Decode),
        "{bytes:02x?}: {error:?}, expected Decode"
    );
}

// Derive anchors: OrderBy's indexed items member is read/clause/order_by.rs:7-12;
// OrderByItem declaration/default rules are read/clause/order_by.rs:36-45;
// FieldPath's Vec<String> shape is read/core/field_path.rs:1-2.
