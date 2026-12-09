//! [`BatchRequest`]-rooted numeric oracles: string aliases, unknown container
//! field rejection, and the nested duplicate-alias decode cap.

use crate::batch::{BatchOp, BatchRequest, QueryEntry};
use crate::wire::codec::{is_wire_mode, wire_decode, wire_encode, StrictIdsError};
use shamir_collections::TMap;
use shamir_types::types::value::QueryValue;

fn entry(op: BatchOp) -> QueryEntry {
    QueryEntry {
        op,
        return_result: true,
        after: Vec::new(),
        when: None,
        abort_on_skip: false,
    }
}

fn request_with(queries: TMap<String, QueryEntry>) -> BatchRequest {
    BatchRequest {
        id: QueryValue::Null,
        name: None,
        transactional: false,
        isolation: None,
        durability: None,
        index_visibility: None,
        visibility_wait: None,
        queries,
        return_all: true,
        return_only: None,
        limits: Default::default(),
        interner_epochs: TMap::default(),
        result_encoding: Default::default(),
    }
}

#[test]
fn batch_request_numeric_aliases_remain_string_keys() {
    let mut queries = TMap::default();
    queries.insert("first".into(), entry(BatchOp::CancelTx(7)));
    queries.insert(
        "second".into(),
        entry(BatchOp::CancelCursorAdmin(crate::wire::CursorId(9))),
    );
    let value = request_with(queries);
    let bytes = wire_encode(&value).unwrap();
    // The dynamic alias keys are string data, not protocol ids.
    assert!(bytes.windows(6).any(|window| window == b"second"));
    assert_eq!(wire_decode::<BatchRequest>(&bytes).unwrap(), value);
    assert!(!is_wire_mode());
}

#[test]
fn batch_request_numeric_rejects_unknown_container_field_ids() {
    // {0: nil, 13: nil}: id 13 is outside the 13 declared BatchRequest fields
    // and the container has deny_unknown_fields.
    let unknown_field = [0x82, 0x00, 0xc0, 0x0d, 0xc0];
    assert!(matches!(
        wire_decode::<BatchRequest>(&unknown_field),
        Err(StrictIdsError::Decode(_))
    ));
    assert!(
        !is_wire_mode(),
        "wire mode must be restored after the error"
    );
}

#[test]
fn nested_batch_numeric_alias_cap_counts_raw_duplicate_entries() {
    // BatchOp::Batch is declaration id 66; SubBatchOp.batch is field id 0 and
    // the empty `bind` map (field 1) is skipped. The inner BatchRequest
    // carries only its `queries` field (id 7): a 1001-entry string map whose
    // aliases are all the SAME string, so raw-entry counting (not distinct
    // keys) must reject at the cap of 1000. The byte stream is built by hand
    // with a loop because TMap insertion would collapse duplicates.
    let cap = 1000usize;
    let mut inner_queries = Vec::new();
    inner_queries.extend_from_slice(&[0xdd]);
    inner_queries.extend_from_slice(&((cap as u32 + 1).to_be_bytes()));
    for _ in 0..=cap {
        inner_queries.extend_from_slice(&[0xa1, b'a']);
        // each alias value: QueryEntry {0: {89: 7}} = BatchOp::CancelTx(7)
        inner_queries.extend_from_slice(&[0x81, 0x00, 0x81, 0x59, 0x07]);
    }
    // inner BatchRequest: {0: nil (id), 7: queries}
    let mut inner = Vec::new();
    inner.extend_from_slice(&[0x82, 0x00, 0xc0, 0x07]);
    inner.extend_from_slice(&inner_queries);
    // SubBatchOp payload: {0: inner BatchRequest}; outer: {66: payload}.
    let mut bytes = vec![0x81, 0x42, 0x81, 0x00];
    bytes.extend_from_slice(&inner);
    assert!(
        wire_decode::<BatchOp>(&bytes).is_err(),
        "raw entry counting must reject the 1001st duplicate alias"
    );
    assert!(
        !is_wire_mode(),
        "wire mode must be restored after the cap error"
    );
}
