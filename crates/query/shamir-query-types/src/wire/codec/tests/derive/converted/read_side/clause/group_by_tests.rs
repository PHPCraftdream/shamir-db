use crate::read::filter::Filter;
use crate::read::GroupBy;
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

// Grouping fields plus the exact Filter::Eq oracle payload borrowed from filter/filter_tests.rs:243-264.
// This GroupBy frame is 22 bytes; recount 1: GroupBy prefix+fields (9) + having key (1) + Filter (12) = 22;
// recount 2: map/key/arrays/team (9) + key (1) + Filter map/id/payload/string values (12) = 22.
const GROUP_TEAM_HAVING_EQ: &[u8] = &[
    0x82, 0x00, 0x91, 0x91, 0xa4, b't', b'e', b'a', b'm', 0x01, 0x81, 0x00, 0x82, 0x00, 0x91, 0xa1,
    b'x', 0x01, 0x81, 0x05, 0xa1, b'y',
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
        field: vec!["x".into()],
        value: crate::read::filter::FilterValue::String("y".into()),
    };
    let with_having = GroupBy {
        fields: vec![vec!["team".into()]],
        having: Some(having.clone()),
    };
    let with_having_twin = GroupByTwin {
        fields: vec![vec!["team".into()]],
        having: Some(having),
    };
    assert_oracle(with_having, with_having_twin, GROUP_TEAM_HAVING_EQ);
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
// at read/core/field_path.rs:1-2. The nested Filter payload is copied from the Filter::Eq golden
// at filter/filter_tests.rs:243-251 (bytes 81 00 82 00 91 a1 78 01 81 05 a1 79).
