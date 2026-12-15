//! Tests for write operations — construction & parsing (numeric contract).
//!
//! Write DTOs are built directly as numeric `DVal` documents (`FieldId`-keyed
//! maps) and round-tripped through the numeric wire codec
//! (`shamir_query_types::wire::codec::{wire_encode, wire_decode}`). The
//! retired named grammar (`doc().set("name", …)`, `values` member) must be
//! refused on the wire.

use shamir_query_types::filter::{Filter, FilterValue};
use shamir_query_types::ops::write::DVal;
use shamir_query_types::read::{FieldId, FieldTarget, IdPath};
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_types::types::common::{new_map, new_map_wc};

use crate::query::write::{
    ConflictAction, DeleteOp, InsertConflict, InsertOp, InsertSelect, SetOp, UpdateOp,
    UpdateReturnMode, UpdateSelect,
};
use crate::query::TableRef;

// ── numeric document helpers ─────────────────────────────────────────────

/// Field id for a test document key (nonzero).
fn fid(id: u64) -> FieldId {
    FieldId::new(id).expect("nonzero test field id")
}

/// One-segment source path.
fn path(id: u64) -> IdPath {
    IdPath::new(vec![fid(id)]).expect("nonempty test path")
}

/// Build one numeric record document: {id → DVal} pairs.
fn record(fields: &[(u64, DVal)]) -> DVal {
    let mut map: shamir_types::types::common::TMap<FieldId, DVal> = new_map_wc(fields.len());
    for (id, value) in fields {
        map.insert(fid(*id), value.clone());
    }
    DVal::Map(map)
}

/// Encode one record to its id-keyed storage msgpack BIN.
fn record_bin(fields: &[(u64, DVal)]) -> Vec<u8> {
    wire_encode(&record(fields)).expect("encode numeric record")
}

// ============================================================================
// INSERT
// ============================================================================

#[test]
fn test_insert_single_record() {
    let op = InsertOp {
        insert_into: TableRef::new("users"),
        records_idmsgpack: vec![record_bin(&[
            (1, DVal::String("Alice".into())),
            (2, DVal::String("alice@example.com".into())),
        ])],
        select: None,
        on_conflict: None,
    };

    assert_eq!(op.insert_into, TableRef::new("users"));
    assert_eq!(op.records_idmsgpack.len(), 1);
    let decoded: DVal = wire_decode(&op.records_idmsgpack[0]).expect("decode record");
    match decoded {
        DVal::Map(map) => {
            assert_eq!(map.get(&fid(1)), Some(&DVal::String("Alice".into())));
            assert_eq!(
                map.get(&fid(2)),
                Some(&DVal::String("alice@example.com".into()))
            );
        }
        other => panic!("record must decode to a numeric map, got {other:?}"),
    }
}

#[test]
fn test_insert_multiple_records() {
    let op = InsertOp {
        insert_into: TableRef::new("users"),
        records_idmsgpack: vec![
            record_bin(&[(1, DVal::String("Alice".into()))]),
            record_bin(&[(1, DVal::String("Bob".into()))]),
            record_bin(&[(1, DVal::String("Charlie".into()))]),
        ],
        select: None,
        on_conflict: None,
    };

    assert_eq!(op.records_idmsgpack.len(), 3);
    let first: DVal = wire_decode(&op.records_idmsgpack[0]).unwrap();
    let second: DVal = wire_decode(&op.records_idmsgpack[1]).unwrap();
    let third: DVal = wire_decode(&op.records_idmsgpack[2]).unwrap();
    let get_name = |value: &DVal| match value {
        DVal::Map(map) => map.get(&fid(1)).cloned(),
        _ => None,
    };
    assert_eq!(get_name(&first), Some(DVal::String("Alice".into())));
    assert_eq!(get_name(&second), Some(DVal::String("Bob".into())));
    assert_eq!(get_name(&third), Some(DVal::String("Charlie".into())));
}

#[test]
fn test_insert_nested_data() {
    let mut nested = new_map();
    nested.insert(fid(10), DVal::String("NYC".into()));
    nested.insert(fid(11), DVal::Array(vec![DVal::Int(1), DVal::Int(2)]));
    let op = InsertOp {
        insert_into: TableRef::new("orders"),
        records_idmsgpack: vec![record_bin(&[
            (1, DVal::Int(1)),
            (2, DVal::Int(100)),
            (12, DVal::Map(nested)),
        ])],
        select: None,
        on_conflict: None,
    };

    let decoded: DVal = wire_decode(&op.records_idmsgpack[0]).unwrap();
    let DVal::Map(map) = decoded else {
        panic!("expected map record")
    };
    let DVal::Map(inner) = map.get(&fid(12)).cloned().unwrap_or(DVal::Null) else {
        panic!("expected nested numeric map")
    };
    assert_eq!(inner.get(&fid(10)), Some(&DVal::String("NYC".into())));
    assert_eq!(
        inner.get(&fid(11)),
        Some(&DVal::Array(vec![DVal::Int(1), DVal::Int(2)]))
    );
}

#[test]
fn test_insert_returning_projection_uses_field_targets() {
    let op = InsertOp {
        insert_into: TableRef::new("users"),
        records_idmsgpack: vec![record_bin(&[(1, DVal::String("Alice".into()))])],
        // RETURNING keeps selected document keys: one-segment source paths
        // (row 5 — not dotted traversal, not output aliases).
        select: Some(InsertSelect {
            fields: Some(vec![FieldTarget::Source(path(1))]),
        }),
        on_conflict: None,
    };
    let select = op.select.expect("returning present");
    let fields = select.fields.expect("fields present");
    assert_eq!(fields.len(), 1);
    let FieldTarget::Source(returned) = &fields[0] else {
        panic!("insert returning fields are one-segment source paths")
    };
    assert_eq!(returned.segments(), &[fid(1)]);
}

#[test]
fn test_insert_on_conflict_atomic_get_or_create() {
    let op = InsertOp {
        insert_into: TableRef::new("users"),
        records_idmsgpack: vec![record_bin(&[(1, DVal::String("Alice".into()))])],
        select: None,
        on_conflict: Some(InsertConflict {
            target: vec![path(1)],
            action: ConflictAction::Select,
        }),
    };
    let conflict = op.on_conflict.expect("conflict present");
    assert_eq!(conflict.target, vec![path(1)]);
}

#[test]
fn test_insert_wire_roundtrip_preserves_id_keys() {
    let op = InsertOp {
        insert_into: TableRef::new("users"),
        records_idmsgpack: vec![record_bin(&[(7, DVal::Int(42))])],
        select: None,
        on_conflict: None,
    };
    let bytes = wire_encode(&op).expect("encode InsertOp");
    let back: InsertOp = wire_decode(&bytes).expect("decode InsertOp");
    assert_eq!(back.insert_into, op.insert_into);
    assert_eq!(back.records_idmsgpack, op.records_idmsgpack);
    assert!(back.select.is_none() && back.on_conflict.is_none());
}

// ============================================================================
// UPDATE
// ============================================================================

#[test]
fn test_update_with_predicate_and_set() {
    let op = UpdateOp {
        update: TableRef::new("users"),
        where_clause: Some(Filter::Eq {
            field: path(1),
            value: FilterValue::String("Alice".into()),
        }),
        set: record(&[(2, DVal::String("new@example.com".into()))]),
        select: None,
        expected_version: None,
    };
    assert_eq!(op.update, TableRef::new("users"));
    assert_eq!(
        op.set,
        record(&[(2, DVal::String("new@example.com".into()))])
    );
    assert!(matches!(op.where_clause, Some(Filter::Eq { .. })));
}

#[test]
fn test_update_returning_uses_record_identity_or_one_segment_paths() {
    let op = UpdateOp {
        update: TableRef::new("users"),
        where_clause: None,
        set: record(&[(2, DVal::Int(5))]),
        select: Some(UpdateSelect {
            return_mode: UpdateReturnMode::After,
            fields: Some(vec![
                FieldTarget::Source(path(2)),
                FieldTarget::RecordIdentity,
            ]),
        }),
        expected_version: None,
    };
    let select = op.select.expect("returning present");
    assert_eq!(select.return_mode, UpdateReturnMode::After);
    let fields = select.fields.expect("fields present");
    assert!(matches!(fields[1], FieldTarget::RecordIdentity));
}

// ============================================================================
// DELETE
// ============================================================================

#[test]
fn test_delete_requires_predicate_and_roundtrips() {
    let op = DeleteOp {
        delete_from: TableRef::new("users"),
        where_clause: Filter::Eq {
            field: path(1),
            value: FilterValue::String("Bob".into()),
        },
        select: Some(shamir_query_types::write::DeleteSelect { fields: None }),
        expected_version: None,
    };
    assert!(matches!(op.where_clause, Filter::Eq { .. }));
    let bytes = wire_encode(&op).expect("encode DeleteOp");
    let back: DeleteOp = wire_decode(&bytes).expect("decode DeleteOp");
    assert_eq!(back.delete_from, op.delete_from);
}

// ============================================================================
// SET (upsert)
// ============================================================================

#[test]
fn test_set_key_and_value_are_numeric_dvals() {
    let op = SetOp {
        set: TableRef::new("config"),
        key: DVal::String("theme".into()),
        value: DVal::String("dark".into()),
    };
    assert_eq!(op.key, DVal::String("theme".into()));
    assert_eq!(op.value, DVal::String("dark".into()));
    let bytes = wire_encode(&op).expect("encode SetOp");
    let back: SetOp = wire_decode(&bytes).expect("decode SetOp");
    assert_eq!(back, op);
}

// ============================================================================
// Retired named grammar refusal
// ============================================================================

#[test]
fn test_named_record_shape_is_refused_on_wire() {
    // A record whose keys are strings (the retired named grammar) must not
    // decode as a numeric `DVal` document: document keys are `FieldId`s and
    // a key "42" is one dictionary lookup, never field id 42.
    let named_bytes =
        rmp_serde::to_vec_named(&shamir_types::types::value::QueryValue::Map(new_map_wc(0)))
            .expect("encode legacy named shape");
    let decoded: Result<DVal, _> = wire_decode(&named_bytes);
    assert!(
        decoded.is_err(),
        "named/untagged document must be refused by the numeric wire decoder"
    );
}

/// A zero field id is refused everywhere a `FieldId` is built.
#[test]
fn test_zero_field_id_is_refused() {
    assert!(FieldId::new(0).is_none());
    let _ = new_map();
}
