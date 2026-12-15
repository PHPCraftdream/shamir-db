use crate::read::filter::Filter;
use crate::read::{FieldId, GroupBy, IdPath, OutputSlot};
use crate::wire::codec::tests::derive::typed_error_contract::{self, Expected};
use crate::wire::codec::{wire_decode, wire_encode};
use shamir_types::mpack;

// Empty grouping fields and output slots; `having: None` is skipped.
// 5 bytes: map header + fields id/empty array + output_slots id/empty array.
const GROUP_EMPTY: &[u8] = &[0x82, 0x00, 0x90, 0x02, 0x90];
// One path with field id 1 and output slot 0; `having` is absent.
// 8 bytes: map header + fields id/[ [1] ] + output_slots id/[0].
const GROUP_ID_1: &[u8] = &[0x82, 0x00, 0x91, 0x91, 0x01, 0x02, 0x91, 0x00];

// Grouping fields plus the exact Filter::Eq oracle payload borrowed from filter/filter_tests.rs:232-240.
// 21 bytes: map header (1) + numeric fields entry (5) + having entry (12) + output_slots entry (3).
const GROUP_ID_1_HAVING_EQ: &[u8] = &[
    0x83, 0x00, 0x91, 0x91, 0x01, 0x01, 0x81, 0x00, 0x82, 0x00, 0x91, 0x01, 0x01, 0x81, 0x05, 0xa1,
    b'y', 0x02, 0x91, 0x00,
];

#[test]
fn group_by_empty_and_numeric_paths_have_exact_bytes() {
    let empty = GroupBy {
        fields: vec![],
        having: None,
        output_slots: vec![],
    };
    assert_eq!(wire_encode(&empty).unwrap(), GROUP_EMPTY);
    assert_eq!(wire_decode::<GroupBy>(GROUP_EMPTY).unwrap(), empty);

    let numeric = GroupBy {
        fields: vec![IdPath::new(vec![FieldId::new(1).unwrap()]).unwrap()],
        having: None,
        output_slots: vec![OutputSlot(0)],
    };
    assert_eq!(wire_encode(&numeric).unwrap(), GROUP_ID_1);
    assert_eq!(wire_decode::<GroupBy>(GROUP_ID_1).unwrap(), numeric);

    // The production numeric serializer refuses named encoding. A legacy
    // named GroupBy with a string path must likewise be rejected by decoding.
    assert!(rmp_serde::to_vec_named(&numeric).is_err());
    let named = rmp_serde::to_vec_named(&mpack!({
        "fields": [["address", "city"]],
        "output_slots": [0]
    }))
    .unwrap();
    assert!(wire_decode::<GroupBy>(&named).is_err());
}

#[test]
fn group_by_numeric_paths_roundtrip_with_having() {
    let having = Filter::Eq {
        field: IdPath::new(vec![FieldId::new(1).unwrap()]).unwrap(),
        value: crate::read::filter::FilterValue::String("y".into()),
    };
    let with_having = GroupBy {
        fields: vec![IdPath::new(vec![FieldId::new(1).unwrap()]).unwrap()],
        having: Some(having),
        output_slots: vec![OutputSlot(0)],
    };
    assert_eq!(wire_encode(&with_having).unwrap(), GROUP_ID_1_HAVING_EQ);
    assert_eq!(
        wire_decode::<GroupBy>(GROUP_ID_1_HAVING_EQ).unwrap(),
        with_having
    );
    // Filter field id remains 1; named Filter bytes are refused by the strict wire entry.
    assert!(wire_decode::<Filter>(&[0x81, 0xa2, b'o', b'p', 0xa2, b'e', b'q']).is_err());
}

fn assert_error(bytes: &[u8], expected: Expected) {
    let error = wire_decode::<GroupBy>(bytes).expect_err("invalid GroupBy frame decoded");
    assert!(
        typed_error_contract::matches(&error, expected),
        "{bytes:02x?}: {error:?}, expected {expected:?}"
    );
}

#[test]
fn group_by_rejects_unknown_member_and_non_map_struct_frames() {
    // `fields`, `having` and `output_slots` are declared ids 0, 1 and 2; id 3 is unknown.
    // 5 bytes: map header + fields id/empty array + unknown id 3/nil.
    assert_error(&[0x82, 0x00, 0x90, 0x03, 0xc0], Expected::Decode);
    // 1 byte: nil token where a struct map is expected.
    assert_error(&[0xc0], Expected::Decode);
}

#[test]
fn group_by_rejects_empty_paths() {
    // An empty field path is not a valid IdPath.
    assert_error(
        &[0x82, 0x00, 0x91, 0x90, 0x02, 0x91, 0x00],
        Expected::Decode,
    );
}
