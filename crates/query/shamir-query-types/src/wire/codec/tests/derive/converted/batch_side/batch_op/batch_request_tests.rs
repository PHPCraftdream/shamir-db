//! [`BatchRequest`]-rooted numeric oracles: operation-slot keys, unknown container
//! field rejection, and the nested duplicate-alias decode cap.

use crate::batch::{BatchOp, BatchRequest, QueryEntry};
use crate::validate_request_alias_caps;
use crate::wire::codec::{is_wire_mode, wire_decode, wire_encode, StrictIdsError};
use shamir_collections::TMap;

fn entry(op: BatchOp) -> QueryEntry {
    QueryEntry {
        op,
        return_result: true,
        after: Vec::new(),
        when: None,
        abort_on_skip: false,
    }
}

fn request_with(queries: TMap<crate::read::OpSlot, QueryEntry>) -> BatchRequest {
    BatchRequest {
        id: 0,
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
fn batch_request_numeric_operation_slots_round_trip() {
    let mut queries = TMap::default();
    queries.insert(crate::read::OpSlot(0), entry(BatchOp::CancelTx(7)));
    queries.insert(
        crate::read::OpSlot(1),
        entry(BatchOp::CancelCursorAdmin(crate::wire::CursorId(9))),
    );
    let value = request_with(queries);
    // Design-derived exact numeric frame (§7: `name` is a tombstoned member;
    // member id 1 is FORBIDDEN and `transactional` must stay at id 2, NOT be
    // shifted down into 1 by a skipped local name field). Hand-counted against
    // the validated oracles in `roots_side/request_tests.rs`
    // (`INNER_BATCH_NUMERIC`): ids {0, 2, 7, 8, 10, 13}, limits = 8a + ten
    // default pairs (41 body bytes), QueryEntry = {0: op, 1: true},
    // CancelTx = 89, CancelCursorAdmin = 90, CursorId is transparent.
    // Retired member 12 `result_encoding` is OMITTED (design line: tombstone
    // `BatchRequest.12 result_encoding`); §B member 13 carries the required
    // data-request scope table `[[repo,Inc]…]` = [["main", Inc16 of 00..0f]],
    // matching the canonical encoding in
    // `roots_side/write_ops/deliver_mode_tests.rs` (EXECUTE_FRAME_C_BATCH).
    // PRODUCTION MISMATCH (the defect): production `BatchRequest` still owns
    // member 12 `result_encoding` and has no `scopes` field, so it emits 0x0c
    // instead of the required 0x0d scope table. The encode/roundtrip
    // assertions below therefore stay RED until production is fixed.
    const EXPECTED: &[u8] = &[
        0x86, 0x00, 0x00, // id 0 as the unsigned zero (0x00), never nil 0xc0
        0x02, 0xc2, // transactional = false (member 1 absent)
        0x07, 0x82, // queries: 2 numeric slots
        0x00, 0x82, 0x00, 0x81, 0x59, 0x07, 0x01, 0xc3, // slot 0: {0:{89:7},1:true}
        0x01, 0x82, 0x00, 0x81, 0x5a, 0x09, 0x01, 0xc3, // slot 1: {0:{90:9},1:true}
        0x08, 0xc3, // return_all = true
        0x0a, 0x8a, 0x00, 0x32, 0x01, 0x0a, 0x02, 0x1e, 0x03, 0xce, 0x00, 0xa0, 0x00, 0x00, 0x04,
        0x04, 0x05, 0xcd, 0x03, 0xe8, 0x06, 0xcd, 0x27, 0x10, 0x07, 0xce, 0x00, 0x0f, 0x42, 0x40,
        0x08, 0xce, 0x00, 0x01, 0x86, 0xa0, 0x09, 0xce, 0x00, 0x0f, 0x42, 0x40,
        0x0d, // §B member 13: scopes = [["main", Inc16]]
        0x91, 0x92, 0xa4, b'm', b'a', b'i', b'n', 0xc4, 0x10, 0x00, 0x01, 0x02, 0x03, 0x04, 0x05,
        0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e, 0x0f,
    ];
    // Numeric operation slots are keys, not dynamic string aliases.
    assert!(!EXPECTED.windows(6).any(|window| window == b"second"));
    // The numeric serializer must NOT emit a member-1 tombstone for the
    // skipped local `name` field nor shift `transactional` into id 1
    // (design §7 forbids member 1 on the wire).
    assert_eq!(wire_encode(&value).unwrap(), EXPECTED);
    assert_eq!(wire_decode::<BatchRequest>(EXPECTED).unwrap(), value);
    assert!(!is_wire_mode());
}

#[test]
fn batch_request_refuses_local_name_on_wire() {
    let mut request = request_with(TMap::default());
    request.name = Some("debug-only".into());
    // Local serialization of the local-only name is not itself forbidden
    // (no generic named `.is_err()` assumption); the wire contract is that
    // the numeric decoder rejects the member-1 frame (design §7).
    let named = rmp_serde::to_vec_named(&request).unwrap();
    assert!(!named.windows(10).any(|window| window == b"debug-only"));
    let with_local_name = [0x83, 0x00, 0x00, 0x01, 0xa1, b'x', 0x07, 0x80];
    assert!(wire_decode::<BatchRequest>(&with_local_name).is_err());
    assert!(!is_wire_mode());
}
#[test]
fn batch_request_numeric_rejects_unknown_container_field_ids() {
    // Hand-built valid minimal base (unsigned request id 0 at member 0,
    // required `queries` map at member 7) plus exactly one unknown container
    // member: id 14, which no design revision assigns (member 13 is the
    // assigned `scopes` slot, so it must NOT be asserted unknown). The base
    // pair bytes are the shared empty-queries inner-batch frame from
    // `roots_side/request_tests.rs` (`INNER_BATCH_NUMERIC`): members
    // {0, 2, 7, 8, 10}, only the map header grows 0x85 -> 0x86 and the
    // unknown pair {14: nil} is appended.
    let mut frame = Vec::new();
    frame.push(0x86);
    frame.extend_from_slice(&[
        0x00, 0x00, // id = unsigned zero
        0x02, 0xc2, // transactional = false (member 1 forbidden)
        0x07, 0x80, // queries = empty numeric-slot map (required member)
        0x08, 0xc2, // return_all = false
    ]);
    frame.push(0x0a);
    frame.push(0x8a);
    frame.extend_from_slice(&[
        0x00, 0x32, 0x01, 0x0a, 0x02, 0x1e, 0x03, 0xce, 0x00, 0xa0, 0x00, 0x00, 0x04, 0x04, 0x05,
        0xcd, 0x03, 0xe8, 0x06, 0xcd, 0x27, 0x10, 0x07, 0xce, 0x00, 0x0f, 0x42, 0x40, 0x08, 0xce,
        0x00, 0x01, 0x86, 0xa0, 0x09, 0xce, 0x00, 0x0f, 0x42, 0x40,
    ]);
    // Positive control: the baseline (map header 0x85, no extra member) is
    // genuinely valid before the mutation.
    frame[0] = 0x85;
    assert!(wire_decode::<BatchRequest>(&frame).is_ok());
    // Mutation: ONLY the unknown member 14 is added.
    frame[0] = 0x86;
    frame.extend_from_slice(&[0x0e, 0xc0]);
    assert!(matches!(
        wire_decode::<BatchRequest>(&frame),
        Err(StrictIdsError::Decode(_))
    ));
    assert!(!is_wire_mode());
}

#[test]
fn nested_batch_numeric_alias_cap_counts_raw_duplicate_entries() {
    // BatchOp::Batch is declaration id 66; SubBatchOp.batch is field id 0 and
    // the empty `bind` map (field 1) is skipped. The inner BatchRequest
    // carries only its `queries` field (id 7): a 1001-entry numeric-slot map whose
    // slots are all the SAME slot, so raw-entry counting (not distinct
    // keys) must reject at the cap of 1000. The byte stream is built by hand
    // with a loop because TMap insertion would collapse duplicates.
    let cap = 1000usize;
    let mut inner_queries = Vec::new();
    inner_queries.extend_from_slice(&[0xdd]);
    inner_queries.extend_from_slice(&((cap as u32 + 1).to_be_bytes()));
    for _ in 0..=cap {
        inner_queries.extend_from_slice(&[0x00]);
        // each alias value: QueryEntry {0: {89: 7}} = BatchOp::CancelTx(7)
        inner_queries.extend_from_slice(&[0x81, 0x00, 0x81, 0x59, 0x07]);
    }
    // inner BatchRequest: {0: u64 request id 0, 7: queries}
    let mut inner = Vec::new();
    inner.extend_from_slice(&[0x82, 0x00, 0x00, 0x07]);
    inner.extend_from_slice(&inner_queries);
    // SubBatchOp payload: {0: inner BatchRequest}; outer: {66: payload}.
    let mut bytes = vec![0x81, 0x42, 0x81, 0x00];
    bytes.extend_from_slice(&inner);
    // Raw preflight is MANDATORY before typed decode (decode_caps module
    // docs): typed `BatchOp` decoding buffers through `QueryValue`, so the
    // raw-wire alias-cap walker must refuse these bytes first.
    assert!(
        validate_request_alias_caps(&bytes).is_err(),
        "raw preflight must refuse the nested body before typed decode"
    );
    assert!(
        wire_decode::<BatchOp>(&bytes).is_err(),
        "raw entry counting must reject the 1001st duplicate alias"
    );
    assert!(
        !is_wire_mode(),
        "wire mode must be restored after the cap error"
    );
}
