use crate::read::filter::Filter;
use crate::read::{FieldId, GroupBy, IdPath};
use crate::wire::codec::tests::derive::typed_error_contract::{self, Expected};
use crate::wire::codec::{wire_decode, wire_encode};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct GroupByTwin {
    fields: Vec<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    having: Option<Filter>,
}

// Empty grouping fields; `having: None` is skipped.
// 3 bytes; recount 1: struct map/id prefix (2) + empty vector (1); recount 2: map header + field id + empty array.
const GROUP_EMPTY: &[u8] = &[0x81, 0x00, 0x90];
// One path with one plain string segment "team"; `having` is absent.
// 9 bytes; recount 1: map/key (2) + fields array (1) + path array (1) + str4 token (5) = 9;
// recount 2: map header + field id + outer array + path array + string marker/data (5) = 9.
const GROUP_TEAM: &[u8] = &[0x81, 0x00, 0x91, 0x91, 0xa4, b't', b'e', b'a', b'm'];

// Grouping fields plus the exact Filter::Eq oracle payload borrowed from filter/filter_tests.rs:232-240.
// GROUP fields keep the named API unchanged, while the Filter path encodes as a numeric ID.
// This GroupBy frame is 21 bytes; recount 1: GroupBy prefix+fields (9) + having key (1) + Filter (11) = 21;
// recount 2: map/key/arrays/team (9) + key (1) + Filter map/id/payload/string values (11) = 21.
const GROUP_TEAM_HAVING_EQ: &[u8] = &[
    0x82, 0x00, 0x91, 0x91, 0xa4, b't', b'e', b'a', b'm', 0x01, 0x81, 0x00, 0x82, 0x00, 0x91, 0x01,
    0x01, 0x81, 0x05, 0xa1, b'y',
];

fn assert_oracle(value: GroupBy, twin: GroupByTwin, golden: &[u8]) {
    assert_eq!(wire_encode(&value).unwrap(), golden);
    assert_eq!(wire_decode::<GroupBy>(golden).unwrap(), value);
    let named = rmp_serde::to_vec_named(&value).unwrap();
    assert_eq!(named, rmp_serde::to_vec_named(&twin).unwrap());
    assert_eq!(rmp_serde::from_slice::<GroupBy>(&named).unwrap(), value);
    let twin_decoded = rmp_serde::from_slice::<GroupByTwin>(&named).unwrap();
    assert_eq!(twin_decoded, twin);
    assert_eq!(rmp_serde::to_vec_named(&twin_decoded).unwrap(), named);
}

#[test]
fn group_by_empty_and_nonempty_paths_have_exact_bytes_with_having_absent() {
    assert_oracle(
        GroupBy {
            fields: vec![],
            having: None,
        },
        GroupByTwin {
            fields: vec![],
            having: None,
        },
        GROUP_EMPTY,
    );
    assert_oracle(
        GroupBy {
            fields: vec![vec!["team".into()]],
            having: None,
        },
        GroupByTwin {
            fields: vec![vec!["team".into()]],
            having: None,
        },
        GROUP_TEAM,
    );
    let having = Filter::Eq {
        field: IdPath::new(vec![FieldId::new(1).unwrap()]).unwrap(),
        value: crate::read::filter::FilterValue::String("y".into()),
    };
    let with_having = GroupBy {
        fields: vec![vec!["team".into()]],
        having: Some(having.clone()),
    };
    assert_eq!(wire_encode(&with_having).unwrap(), GROUP_TEAM_HAVING_EQ);
    assert_eq!(
        wire_decode::<GroupBy>(GROUP_TEAM_HAVING_EQ).unwrap(),
        with_having
    );
    // Named source-map Filter bytes are refused by the strict wire entry.
    assert!(wire_decode::<Filter>(&[0x81, 0xa2, b'o', b'p', 0xa2, b'e', b'q']).is_err());
    assert!(rmp_serde::to_vec_named(&with_having).is_err());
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
    // `fields` and `having` are declared ids 0 and 1; id 2 is unknown under deny_unknown_fields.
    // 5 bytes; recount 1: map header + field id 0 + empty array + key 2 + nil = 5;
    // recount 2: 1 + 1 + 1 + 1 + 1 = 5.
    assert_error(&[0x82, 0x00, 0x90, 0x02, 0xc0], Expected::Decode);
    // 1 byte; recount 1: nil token; recount 2: one MessagePack token where a struct map is expected.
    assert_error(&[0xc0], Expected::Decode);
}

// Derive anchors: fields/having attrs are read/clause/group_by.rs:7-16; FieldPath is Vec<String>
// at read/core/field_path.rs:1-2. GROUP fields keep the named API unchanged, while the nested Filter
// path encodes as a numeric ID; the Filter::Eq payload is copied from the golden at
// filter/filter_tests.rs:232-240 (bytes 81 00 82 00 91 01 01 81 05 a1 79).
