//! [`QueryEntry`] numeric/named wire oracles: named bytes unchanged, numeric
//! ids 0 to 4 with the gaps of omitted optionals, and typed rejections.

use crate::batch::{BatchOp, QueryEntry};
use crate::read::ReadQuery;
use crate::wire::codec::{is_wire_mode, wire_decode, wire_encode};

fn plain() -> QueryEntry {
    QueryEntry {
        op: BatchOp::Read(ReadQuery::new("items")),
        return_result: true,
        after: Vec::new(),
        when: None,
        abort_on_skip: false,
    }
}

/// Named `ReadQuery::new("items")` body (from + select), reused as the
/// flatten contribution of the op.
const READ_NAMED: &[u8] = &[
    0xa4, b'f', b'r', b'o', b'm', 0xa5, b'i', b't', b'e', b'm', b's', 0xa6, b's', b'e', b'l', b'e',
    b'c', b't', 0x82, 0xa5, b'i', b't', b'e', b'm', b's', 0x91, 0x81, 0xa4, b't', b'y', b'p', b'e',
    0xa3, b'a', b'l', b'l', 0xa8, b'd', b'i', b's', b't', b'i', b'n', b'c', b't', 0xc2,
];

/// `SelectItem` is not converted on this branch, so the numeric oracles use an
/// operation without unconverted children and frame its own numeric bytes.
fn numeric_entry() -> QueryEntry {
    QueryEntry {
        op: serde_json::from_str::<BatchOp>(r#"{"drop_db":"x"}"#).unwrap(),
        return_result: true,
        after: Vec::new(),
        when: None,
        abort_on_skip: false,
    }
}

fn numeric_op_bytes() -> Vec<u8> {
    wire_encode(&numeric_entry().op).unwrap()
}

#[test]
fn query_entry_named_bytes_are_unchanged_for_plain_and_populated_entries() {
    // Plain entry: flatten(op) + return_result true; after/when/abort skipped.
    let mut plain_named = vec![0x83u8];
    plain_named.extend_from_slice(READ_NAMED);
    plain_named.extend_from_slice(&[
        0xad, b'r', b'e', b't', b'u', b'r', b'n', b'_', b'r', b'e', b's', b'u', b'l', b't', 0xc3,
    ]);
    assert_eq!(rmp_serde::to_vec_named(&plain()).unwrap(), plain_named);
    assert_eq!(
        rmp_serde::from_slice::<QueryEntry>(&plain_named).unwrap(),
        plain()
    );

    // Every optional field except `when`: return_result false, after, abort_on_skip.
    let populated = QueryEntry {
        return_result: false,
        after: vec![crate::read::OpSlot(0)],
        abort_on_skip: true,
        ..plain()
    };
    let mut populated_named = vec![0x85u8];
    populated_named.extend_from_slice(READ_NAMED);
    populated_named.extend_from_slice(&[
        0xad, b'r', b'e', b't', b'u', b'r', b'n', b'_', b'r', b'e', b's', b'u', b'l', b't', 0xc2,
        0xa5, b'a', b'f', b't', b'e', b'r', 0x91, 0xa1, b'x', 0xad, b'a', b'b', b'o', b'r', b't',
        b'_', b'o', b'n', b'_', b's', b'k', b'i', b'p', 0xc3,
    ]);
    assert_eq!(
        rmp_serde::to_vec_named(&populated).unwrap(),
        populated_named
    );
    assert_eq!(
        rmp_serde::from_slice::<QueryEntry>(&populated_named).unwrap(),
        populated
    );
}

#[test]
fn query_entry_named_flatten_shorthand_still_decodes() {
    // A bare op map (no entry options) decodes with all defaults.
    let mut shorthand = vec![0x81u8];
    shorthand.extend_from_slice(READ_NAMED);
    let decoded: QueryEntry = rmp_serde::from_slice(&shorthand).unwrap();
    assert_eq!(decoded, plain());
}

#[test]
fn query_entry_numeric_ids_keep_gaps_of_omitted_optionals() {
    let op = numeric_op_bytes();
    // `DropDb` is declaration id 6 with the single payload field 0.
    assert_eq!(op, [0x81, 0x06, 0x81, 0x00, 0xa1, b'x']);

    // return_result is always written (id 1); after, when and abort_on_skip are skipped.
    let mut plain_numeric = vec![0x82u8, 0x00];
    plain_numeric.extend_from_slice(&op);
    plain_numeric.extend_from_slice(&[0x01, 0xc3]);
    assert_eq!(wire_encode(&numeric_entry()).unwrap(), plain_numeric);
    assert_eq!(
        wire_decode::<QueryEntry>(&plain_numeric).unwrap(),
        numeric_entry()
    );

    // Ids 0, 1, 2, 4: `when` (id 3) stays None and leaves the gap.
    let populated = QueryEntry {
        return_result: false,
        after: vec![crate::read::OpSlot(0)],
        abort_on_skip: true,
        ..numeric_entry()
    };
    let mut populated_numeric = vec![0x84u8, 0x00];
    populated_numeric.extend_from_slice(&op);
    populated_numeric.extend_from_slice(&[0x01, 0xc2, 0x02, 0x91, 0x00, 0x04, 0xc3]);
    assert_eq!(wire_encode(&populated).unwrap(), populated_numeric);
    assert_eq!(
        wire_decode::<QueryEntry>(&populated_numeric).unwrap(),
        populated
    );
    assert!(!is_wire_mode());
}

#[test]
fn query_entry_numeric_rejects_unknown_ids_and_restores_wire_mode() {
    let mut unknown = vec![0x83u8, 0x00];
    unknown.extend_from_slice(&numeric_op_bytes());
    unknown.extend_from_slice(&[0x01, 0xc3, 0x05, 0xc0]); // id 5 does not exist
    assert!(wire_decode::<QueryEntry>(&unknown).is_err());
    assert!(
        !is_wire_mode(),
        "wire mode must be restored after the error"
    );
}
