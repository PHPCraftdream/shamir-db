//! Round-trip tests for `InsertOp`, including the new `records_idmsgpack`
//! pass-through field.

use serde_bytes::ByteBuf;
use shamir_types::mpack;
use shamir_types::types::value::QueryValue;

use crate::read::{FieldId, IdPath};
use crate::write::{ConflictAction, InsertConflict, InsertOp};
use crate::TableRef; // TableRef::new used in helper

// ── helpers ─────────────────────────────────────────────────────────────────

fn table_ref() -> TableRef {
    TableRef::new("users")
}

// ── test 1: old-payload (no records_idmsgpack) deserializes with default ────

/// An old client that knows nothing about `records_idmsgpack` sends a payload
/// without the field. Deserialization must succeed and the field must default
/// to an empty Vec — proving forward-compat for legacy senders.
#[test]
fn insert_op_old_payload_defaults_records_idmsgpack_to_empty() {
    // Old wire payload: only `insert_into` (as string — TableRef wire format)
    // + `values`, no `records_idmsgpack`.
    let old: InsertOp = rmp_serde::from_slice(
        &rmp_serde::to_vec_named(&mpack!({
            "insert_into": "users",
            "values": []
        }))
        .unwrap(),
    )
    .unwrap();

    assert!(
        old.records_idmsgpack.is_empty(),
        "absent records_idmsgpack must default to empty Vec"
    );
}

// ── test 2: new InsertOp with records_idmsgpack round-trips via rmp_serde ───

/// A new-style `InsertOp` with `records_idmsgpack` populated must survive a
/// msgpack serialize → deserialize cycle and compare equal.
///
/// Also proves that `ByteBuf` serializes as msgpack `bin` (not seq-of-u8):
/// the `serde_bytes` attribute emits a single bin token per element, and
/// rmp_serde reassembles it back to an identical `ByteBuf`.
#[test]
fn insert_op_records_idmsgpack_roundtrip_via_msgpack() {
    let raw_record: Vec<u8> = vec![0x82, 0x01, 0xa5, 0x61, 0x6c, 0x69, 0x63, 0x65];
    let op = InsertOp {
        insert_into: table_ref(),
        values: vec![QueryValue::Null],
        records_idmsgpack: vec![ByteBuf::from(raw_record.clone())],
        select: None,
        on_conflict: None,
    };

    // Serialize to msgpack (named map format — the real transport shape).
    let bytes = rmp_serde::to_vec_named(&op).unwrap();

    // Verify the element is msgpack bin, NOT a seq-of-u8 (array of ints).
    // msgpack bin-8 format code is 0xc4.  If serde_bytes is working correctly,
    // the serialized form contains 0xc4 (bin8 marker) followed by the length
    // byte and the payload — not 0x98 (fixarray) / 0xdc (array-16).
    assert!(
        bytes.contains(&0xc4),
        "records_idmsgpack element must serialize as msgpack bin8 (0xc4), \
         not as a seq-of-u8 array: bytes={bytes:x?}"
    );

    // Full round-trip equality.
    let back: InsertOp = rmp_serde::from_slice(&bytes).unwrap();
    assert_eq!(op, back, "InsertOp must round-trip via msgpack");
    assert_eq!(
        back.records_idmsgpack[0].as_ref(),
        raw_record.as_slice(),
        "deserialized bytes must match original"
    );
}

// ── test 3: on_conflict named wire roundtrip ─────────────────────────────────

/// The documented wire shape `"on_conflict": {"target": [[1]],
/// "action": "select"}` must round-trip through named msgpack unchanged.
#[test]
fn insert_op_on_conflict_named_roundtrip() {
    let op = InsertOp {
        insert_into: table_ref(),
        values: vec![QueryValue::Null],
        records_idmsgpack: Vec::new(),
        select: None,
        on_conflict: Some(InsertConflict {
            target: vec![IdPath::new(vec![FieldId::new(1).unwrap()]).unwrap()],
            action: ConflictAction::Select,
        }),
    };

    let bytes = rmp_serde::to_vec_named(&op).unwrap();
    let back: InsertOp = rmp_serde::from_slice(&bytes).unwrap();
    assert_eq!(op, back, "InsertOp with on_conflict must round-trip");
    let conflict = back.on_conflict.expect("on_conflict must survive");
    assert_eq!(
        conflict.target,
        vec![IdPath::new(vec![FieldId::new(1).unwrap()]).unwrap()]
    );
    assert_eq!(conflict.action, ConflictAction::Select);
}

// ── test 4: absent on_conflict = old wire bytes byte-for-byte ────────────────

/// Backward compatibility: an `InsertOp` without `on_conflict` must serialize
/// to EXACTLY the bytes the old `InsertOp` shape produced (field skipped, not
/// `null`), so old receivers and proxies see the identical payload.
#[test]
fn insert_op_absent_on_conflict_serializes_as_old_shape() {
    let new_shape: InsertOp = rmp_serde::from_slice(
        &rmp_serde::to_vec_named(&mpack!({
            "insert_into": "users",
            "values": []
        }))
        .unwrap(),
    )
    .unwrap();

    let with_field = rmp_serde::to_vec_named(&new_shape).unwrap();
    let old_bytes = rmp_serde::to_vec_named(&mpack!({
        "insert_into": "users",
        "values": []
    }))
    .unwrap();
    assert_eq!(
        with_field, old_bytes,
        "absent on_conflict must not add any bytes to the wire shape"
    );
}

// ── test 5: on_conflict contract — deny_unknown_fields, lowercase action ─────

/// `InsertConflict` is `deny_unknown_fields`: an unknown member is a wire
/// error, not a silently dropped field. `ConflictAction` serializes
/// lowercase: `"select"` parses, anything else (e.g. `"SELECT"`, `"ignore"`)
/// is rejected.
#[test]
fn insert_conflict_rejects_unknown_fields_and_non_lowercase_action() {
    let good = rmp_serde::to_vec_named(&mpack!({
        "target": [[1]],
        "action": "select"
    }))
    .unwrap();
    let conflict: InsertConflict = rmp_serde::from_slice(&good).unwrap();
    assert_eq!(
        conflict.target,
        vec![IdPath::new(vec![FieldId::new(1).unwrap()]).unwrap()]
    );
    assert_eq!(conflict.action, ConflictAction::Select);

    let empty = rmp_serde::to_vec_named(&mpack!({
        "target": [],
        "action": "select"
    }))
    .unwrap();
    assert!(rmp_serde::from_slice::<InsertConflict>(&empty).is_err());

    let nested = rmp_serde::to_vec_named(&mpack!({
        "target": [[1, 2]],
        "action": "select"
    }))
    .unwrap();
    assert!(rmp_serde::from_slice::<InsertConflict>(&nested).is_err());

    let duplicate = rmp_serde::to_vec_named(&mpack!({
        "target": [[1], [1]],
        "action": "select"
    }))
    .unwrap();
    assert!(rmp_serde::from_slice::<InsertConflict>(&duplicate).is_err());

    let unknown = rmp_serde::to_vec_named(&mpack!({
        "target": [[1]],
        "action": "select",
        "extra": 1
    }))
    .unwrap();
    assert!(
        rmp_serde::from_slice::<InsertConflict>(&unknown).is_err(),
        "unknown fields must be denied on InsertConflict"
    );

    let upper = rmp_serde::to_vec_named(&mpack!({
        "target": [[1]],
        "action": "SELECT"
    }))
    .unwrap();
    assert!(
        rmp_serde::from_slice::<InsertConflict>(&upper).is_err(),
        "action must be the lowercase wire form"
    );
}
