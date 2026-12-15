//! Serde round-trip + dispatch tests for [`ForEachOp`] (Epic04/B, #653).

use shamir_collections::TMap;
use shamir_types::mpack;
use shamir_types::types::value::QueryValue;

use crate::batch::{BatchLimits, BatchOp, BatchRequest, ForEachOp, ResultEncoding};
use crate::filter::FilterValue;
use crate::read::BindingSlot;

fn empty_inner_batch() -> BatchRequest {
    BatchRequest {
        id: 1,
        name: None,
        transactional: false,
        isolation: None,
        visibility_wait: None,
        durability: None,
        index_visibility: None,
        queries: TMap::default(),
        return_all: true,
        return_only: None,
        limits: BatchLimits::default(),
        interner_epochs: TMap::default(),
        result_encoding: ResultEncoding::default(),
    }
}

#[test]
fn for_each_serde_roundtrip() {
    let op = BatchOp::ForEach(ForEachOp {
        over: FilterValue::query_ref_with_path(
            crate::read::OpSlot(0),
            vec![
                crate::read::NavStep::All,
                crate::read::NavStep::Field(crate::read::FieldId::new(1).unwrap()),
            ],
        ),
        bind_row: BindingSlot(0),
        batch: empty_inner_batch(),
    });

    let bytes = rmp_serde::to_vec_named(&op).unwrap();
    let back: BatchOp = rmp_serde::from_slice(&bytes).unwrap();
    assert_eq!(op, back);
}

#[test]
fn for_each_dispatch_by_for_each_key() {
    let request = mpack!({
        "over": {8_i64: {0_i64: 0_i64, 1_i64: [2_i64, {0_i64: 0_i64}]}},
        "bind_row": 0_u64,
        "for_each": { "id": 1_i64, "queries": {} }
    });
    let bytes = rmp_serde::to_vec_named(&request).unwrap();
    let op: BatchOp = rmp_serde::from_slice(&bytes).unwrap();
    assert!(matches!(op, BatchOp::ForEach(_)));
}

#[test]
fn for_each_is_write_reflects_body() {
    // Empty body → not a write.
    let read_only = BatchOp::ForEach(ForEachOp {
        over: FilterValue::Array(vec![]),
        bind_row: BindingSlot(0),
        batch: empty_inner_batch(),
    });
    assert!(!read_only.is_write());

    // A body containing an Insert → write, regardless of iteration count
    // (ADR Decision 5: classification is over the FULL static body, not
    // the runtime iteration count).
    let mut queries = TMap::default();
    queries.insert(
        crate::read::OpSlot(1),
        crate::batch::QueryEntry {
            op: BatchOp::Insert(crate::write::InsertOp {
                insert_into: crate::TableRef::new("orders"),
                values: vec![QueryValue::Map(Default::default())],
                records_idmsgpack: Vec::new(),
                select: None,

                on_conflict: None,
            }),
            return_result: true,
            after: Vec::new(),
            when: None,
            abort_on_skip: false,
        },
    );
    let mut inner = empty_inner_batch();
    inner.queries = queries;
    let write_body = BatchOp::ForEach(ForEachOp {
        // Zero iterations at runtime — still classified as a write.
        over: FilterValue::Array(vec![]),
        bind_row: BindingSlot(0),
        batch: inner,
    });
    assert!(write_body.is_write());
}

#[test]
fn for_each_table_ref_and_required_access_are_none() {
    let op = BatchOp::ForEach(ForEachOp {
        over: FilterValue::Array(vec![]),
        bind_row: BindingSlot(0),
        batch: empty_inner_batch(),
    });
    assert!(op.table_ref().is_none());
    assert!(op.required_access("test_db").is_none());
}
