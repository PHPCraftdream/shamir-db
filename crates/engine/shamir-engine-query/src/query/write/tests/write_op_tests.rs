//! Tests for write operations — construction & parsing (numeric contract).
//!
//! Write DTOs are built directly as numeric `DVal` documents (`FieldId`-keyed
//! maps) and round-tripped through the numeric wire codec
//! (`shamir_query_types::wire::codec::{wire_encode, wire_decode}`). The
//! retired named grammar (`doc().set("name", …)`, `values` member) must be
//! refused on the wire.

use shamir_query_types::filter::{Filter, FilterValue};
use shamir_query_types::read::{FieldId, FieldTarget, IdPath};
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::write::{ByteBuf, DVal};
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
fn record_bin(fields: &[(u64, DVal)]) -> ByteBuf {
    wire_encode(&record(fields))
        .expect("encode numeric record")
        .into()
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
            field: FieldTarget::Source(path(1)),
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
            return_mode: UpdateReturnMode::Changed,
            fields: Some(vec![
                FieldTarget::Source(path(2)),
                FieldTarget::RecordIdentity,
            ]),
        }),
        expected_version: None,
    };
    let select = op.select.expect("returning present");
    assert_eq!(select.return_mode, UpdateReturnMode::Changed);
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
            field: FieldTarget::Source(path(1)),
            value: FilterValue::String("Bob".into()),
        },
        select: Some(shamir_query_types::write::DeleteSelect { fields: None }),
        expected_version: None,
    };
    assert!(matches!(op.where_clause, Filter::Eq { .. }));
    let bytes = wire_encode(&op).expect("encode DeleteOp");
    let back: DeleteOp = wire_decode(&bytes).expect("decode DeleteOp");
    assert_eq!(back.delete_from, op.delete_from);
    assert_eq!(back.where_clause, op.where_clause);
    assert_eq!(back.select, op.select);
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
fn test_empty_map_is_valid_empty_dval_map() {
    // An empty map carries no string keys, so it is a VALID `DVal::Map`
    // (zero entries): emptiness is not the retired named grammar. Only a
    // map with a name-bearing key is refused (see the hostile-key test).
    let bytes =
        rmp_serde::to_vec_named(&shamir_types::types::value::QueryValue::Map(new_map_wc(0)))
            .expect("encode empty map");
    let decoded: DVal = wire_decode(&bytes).expect("empty map is a valid DVal::Map");
    assert_eq!(decoded, DVal::Map(new_map_wc(0)));
}

/// A genuine hostile string-key document (a field-spelling key riding on the
/// retired named grammar, not an empty map) must be refused: document keys on
/// the numeric wire are `FieldId`s only, and a name-bearing key is one
/// dictionary lookup, never admissible as text.
#[test]
fn test_hostile_string_key_document_is_refused_on_wire() {
    let mut hostile = new_map_wc(1);
    hostile.insert(
        "secret_field".to_owned(),
        shamir_types::types::value::QueryValue::Str("y".into()),
    );
    let bytes = rmp_serde::to_vec_named(&shamir_types::types::value::QueryValue::Map(hostile))
        .expect("encode hostile named document");
    let decoded: Result<DVal, _> = wire_decode(&bytes);
    assert!(
        decoded.is_err(),
        "string-keyed document must be refused by the numeric wire decoder"
    );
}

/// A zero field id is refused everywhere a `FieldId` is built.
#[test]
fn test_zero_field_id_is_refused() {
    assert!(FieldId::new(0).is_none());
    let _ = new_map::<u64, u64>();
}
