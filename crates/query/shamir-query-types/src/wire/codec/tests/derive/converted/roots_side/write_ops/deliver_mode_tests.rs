use crate::batch::{BatchLimits, BatchOp, BatchRequest, QueryEntry, ResultEncoding, SubBatchOp};
use crate::call::CallOp;
use crate::filter::{FieldId, Filter, FilterValue, IdPath};
use crate::read::ReadQuery;
use crate::subscribe::DeliverMode;
use crate::wire::codec::tests::derive::typed_error_contract::{self, Expected};
use crate::wire::codec::{is_wire_mode, wire_decode, wire_encode};
use shamir_collections::TMap;

/// The BatchRequest subframe copied BYTE-FOR-BYTE from the existing numeric
/// execute golden: `roots_side/execute_oracle_tests.rs` fn `frame_c_numeric`
/// (lines 589-611), `frame_c_numeric()[11..]` — the full `DbRequest::Execute`
/// FRAME C batch (89 bytes; the root + Execute payload prefix is 11 bytes:
/// 81 02 | 83 00 04 | 01 a3"db0" | 02). The subframe composes the existing
/// goldens READ_QUERY_PLAIN_NUMERIC (lines 298-300),
/// FILTER_IS_NULL_NUMERIC (lines 304-306) and LIMITS_NUMERIC (lines 207-219)
/// exactly as the oracle file assembles them.
/// 89 bytes; recount 1: 86 | 00 c0 | 02 c2 | 07 | 81 a1"w" | 83 00 81 00
/// with READ_QUERY_PLAIN(15), then 01 c3, 03, FILTER_IS_NULL(12), 08 c2 0a,
/// LIMITS(41) and 0c 00: 1+2+2+1+3+4+15+2+1+12+3+41+2 = 89; recount 2:
/// the copied list holds 89 entries, and `wire_encode` of the reconstructed
/// value below must reproduce it exactly.
const EXECUTE_FRAME_C_BATCH: &[u8] = &[
    0x86, //
    0x00, 0xc0, //
    0x02, 0xc2, //
    0x07, //
    0x81, 0xa1, b'w', //
    0x83, 0x00, 0x81, 0x00, //
    0x82, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x01, 0x82, 0x00, 0x91, 0x00, 0x01,
    0xc2, //
    0x01, 0xc3, //
    0x03, //
    0x81, 0x09, 0x81, 0x00, 0x91, 0xa6, b'a', b'c', b't', b'i', b'v', b'e', //
    0x08, 0xc2, 0x0a, //
    0x8a, 0x00, 0x32, 0x01, 0x0a, 0x02, 0x1e, 0x03, 0xce, 0x00, 0xa0, 0x00, 0x00, 0x04, 0x04, 0x05,
    0xcd, 0x03, 0xe8, 0x06, 0xcd, 0x27, 0x10, 0x07, 0xce, 0x00, 0x0f, 0x42, 0x40, 0x08, 0xce, 0x00,
    0x01, 0x86, 0xa0, 0x09, 0xce, 0x00, 0x0f, 0x42, 0x40, //
    0x0c, 0x00,
];

/// The BatchRequest value the copied subframe decodes to, reconstructed from
/// the EXISTING sample shape of `execute_oracle_tests.rs`: its `batch()`
/// helper (lines 150-166) with the single `when_entry()` alias "w"
/// (lines 123-130 + 113-121). `ReadQuery::new("users")` is the sample whose
/// numeric bytes the oracle pins as READ_QUERY_PLAIN_NUMERIC, and the batch
/// helper fixes id Null, transactional false, return_all false, default
/// limits, result_encoding Name — the six written ids {0, 2, 7, 8, 10, 12}.
fn frame_c_batch_value() -> BatchRequest {
    let mut queries = TMap::default();
    queries.insert(
        crate::read::OpSlot(2),
        QueryEntry {
            op: BatchOp::Read(ReadQuery::new("users")),
            return_result: true,
            after: Vec::new(),
            when: Some(Filter::IsNull {
                field: crate::read::FieldTarget::Source(
                    IdPath::new(vec![FieldId::new(21).unwrap()]).unwrap(),
                ),
            }),
            abort_on_skip: false,
        },
    );
    BatchRequest {
        id: 0,
        name: None,
        transactional: false,
        isolation: None,
        durability: None,
        index_visibility: None,
        visibility_wait: None,
        queries,
        return_all: false,
        return_only: None,
        limits: BatchLimits::default(),
        interner_epochs: TMap::default(),
        result_encoding: ResultEncoding::Name,
    }
}

#[test]
fn deliver_mode_variants_have_exact_numeric_bytes() {
    // Unit variants: bare declaration ids (Records 0, Keys 1).
    // 1 byte each; recount: the bare byte IS the whole frame.
    assert_eq!(wire_encode(&DeliverMode::Records).unwrap(), &[0x00]);
    assert_eq!(wire_encode(&DeliverMode::Keys).unwrap(), &[0x01]);
    assert_eq!(
        wire_decode::<DeliverMode>(&[0x00]).unwrap(),
        DeliverMode::Records
    );
    assert_eq!(
        wire_decode::<DeliverMode>(&[0x01]).unwrap(),
        DeliverMode::Keys
    );

    // Newtype Batch: the payload is the EXISTING execute FRAME C batch
    // subframe (copied byte-for-byte above, reconstructed from the same
    // sample shape): {2: {0: <EXECUTE_FRAME_C_BATCH>}}.
    // 93 bytes; recount 1: 2 + (1 + 1 + 89) = 93; recount 2: [81 02] + [81 00]
    // + [89].
    let batch = frame_c_batch_value();
    // The copy is proven byte-for-byte: encoding the reconstructed value
    // reproduces the copied subframe exactly.
    assert_eq!(wire_encode(&batch).unwrap(), EXECUTE_FRAME_C_BATCH);
    assert_eq!(EXECUTE_FRAME_C_BATCH.len(), 89);
    assert_eq!(
        wire_decode::<BatchRequest>(EXECUTE_FRAME_C_BATCH).unwrap(),
        batch
    );
    let sub = SubBatchOp {
        batch,
        bind: TMap::default(),
    };
    let batch_frame = wire_encode(&DeliverMode::Batch(sub.clone())).unwrap();
    assert_eq!(
        batch_frame,
        [
            &[0x81u8, 0x02][..],
            &[0x81, 0x00][..],
            EXECUTE_FRAME_C_BATCH
        ]
        .concat()
    );
    assert_eq!(batch_frame.len(), 93, "2 + 2 + 89");
    assert_eq!(
        wire_decode::<DeliverMode>(&batch_frame).unwrap(),
        DeliverMode::Batch(sub)
    );
    // DeliverMode::Call is deliberately NOT pinned here: no existing
    // `converted/` oracle supplies exact CallOp payload bytes, and inventing
    // them is forbidden — the case is reported as unpinned.
    assert!(!is_wire_mode());
}

fn assert_rejected(bytes: &[u8], expected: Expected) {
    let error = wire_decode::<DeliverMode>(bytes).expect_err("invalid frame unexpectedly decoded");
    assert!(
        typed_error_contract::matches(&error, expected),
        "{bytes:02x?} gave {error:?}, expected {expected:?}"
    );
    assert!(!is_wire_mode(), "wire mode must be restored after errors");
}

#[test]
fn deliver_mode_enum_rejects_frames_with_derived_decode_classes() {
    // `DeliverMode` is a PLAIN derived enum WITHOUT the `WireCodec` derive:
    // it goes through `wire_encode`/`wire_decode` over plain serde + plain
    // rmp-serde `Deserialize`. Per the binding lessons of this round (and
    // the direct precedent of `ddl_side/ddl_op_kind_tests.rs` lines 237-249,
    // the same derive shape): a STRING or SIGNED identifier at the
    // enum-identifier position is `InvalidIdentifier` (`strict_ids.rs`),
    // and an unknown unsigned variant index, an empty enum map, a bare
    // payload id and a second enum-map entry are ALL `Decode` (plain
    // rmp-serde `decode.rs` enum handling).
    // String identifier -> InvalidIdentifier (line 239 precedent).
    assert_rejected(&[0x81, 0xa1, b'x', 0xc0], Expected::InvalidIdentifier);
    // Signed identifier -> InvalidIdentifier (line 240 precedent).
    assert_rejected(&[0x81, 0xd0, 0x00, 0xc0], Expected::InvalidIdentifier);
    // Unknown unsigned index 4 (0..3 are declared) -> Decode (line 238).
    assert_rejected(&[0x81, 0x04, 0xc0], Expected::Decode);
    // Empty enum map -> Decode (line 241).
    assert_rejected(&[0x80], Expected::Decode);
    // Bare id of a PAYLOAD variant (2 Batch, 3 Call) -> Decode (line 242).
    assert_rejected(&[0x02], Expected::Decode);
    assert_rejected(&[0x03], Expected::Decode);
    // Second enum-map entry -> Decode (line 243).
    assert_rejected(&[0x82, 0x00, 0xc0, 0x01, 0xc0], Expected::Decode);
    // Wrong payload type: nil where the SubBatchOp struct map lives -> Decode
    // (line 244).
    assert_rejected(&[0x81, 0x02, 0xc0], Expected::Decode);
}

// ---------------------------------------------------------------------------
// DeliverMode::Call (variant id 3) — exact bytes against the real encoder.
// `CallOp` is a plain derived struct (`ops/call/call_op.rs`, ids 0 call,
// 1 params (skip-empty), 2 repo), so the numeric payload is an indexed map
// and the named payload is the string-keyed map; `DeliverMode` itself is a
// plain derived enum, so the numeric frame is the one-entry map {3: payload}
// and the named frame is {"call": payload}.
// ---------------------------------------------------------------------------

#[test]
fn deliver_mode_call_has_exact_numeric_and_named_bytes() {
    // Plain call, empty params (id-1 hole), default repo written explicitly:
    // CALL_NUMERIC.len() = 13. Recount (1): 81 03 | 82 | 00 a2"fn" | 02
    // a4"main" = 2+1+4+6 = 13. Recount (2): root map + variant id 3 +
    // payload map header + three pairs = 1+1+1+4+6 = 13 bytes for const
    // CALL_NUMERIC.
    const CALL_NUMERIC_LEN: usize = 13;
    let call = CallOp {
        call: "fn".into(),
        params: Vec::new(),
        repo: "main".into(),
    };
    const CALL_NUMERIC: &[u8] = &[
        0x81, 0x03, 0x82, 0x00, 0xa2, b'f', b'n', 0x02, 0xa4, b'm', b'a', b'i', b'n',
    ];
    assert_eq!(
        wire_encode(&DeliverMode::Call(call.clone())).unwrap(),
        CALL_NUMERIC
    );
    assert_eq!(CALL_NUMERIC.len(), CALL_NUMERIC_LEN);
    assert_eq!(
        wire_decode::<DeliverMode>(CALL_NUMERIC).unwrap(),
        DeliverMode::Call(call.clone())
    );

    // The id-1 hole (params skipped): CALL_HOLE is 7 bytes; recount (1):
    // 81 03 81 00 a2"fn" = 2+1+1+3 = 7; recount (2): root map + id + payload
    // map header + one pair = 7 bytes for const CALL_HOLE.
    const CALL_HOLE_LEN: usize = 7;
    const CALL_HOLE: &[u8] = &[0x81, 0x03, 0x81, 0x00, 0xa2, b'f', b'n'];
    let decoded = wire_decode::<DeliverMode>(CALL_HOLE).unwrap();
    assert_eq!(CALL_HOLE.len(), CALL_HOLE_LEN);
    assert_eq!(decoded, DeliverMode::Call(call.clone()));
    assert_eq!(wire_encode(&decoded).unwrap(), CALL_NUMERIC);

    // Named bytes for the same value: {"call": {"call": "fn", "repo":
    // "main"}} — CALL_NAMED.len() = 25. Recount (1): 81 a4"call" | 82 |
    // a4"call" a2"fn" | a4"repo" a4"main" = 6+1+8+10 = 25. Recount (2):
    // outer 1+5 + inner 1 + 4+3 + 5+6 = 25 bytes for const CALL_NAMED.
    const CALL_NAMED_LEN: usize = 25;
    const CALL_NAMED: &[u8] = &[
        0x81, 0xa4, b'c', b'a', b'l', b'l', 0x82, 0xa4, b'c', b'a', b'l', b'l', 0xa2, b'f', b'n',
        0xa4, b'r', b'e', b'p', b'o', 0xa4, b'm', b'a', b'i', b'n',
    ];
    assert_eq!(
        rmp_serde::to_vec_named(&DeliverMode::Call(call.clone())).unwrap(),
        CALL_NAMED
    );
    assert_eq!(CALL_NAMED.len(), CALL_NAMED_LEN);
    assert_eq!(
        rmp_serde::from_slice::<DeliverMode>(CALL_NAMED).unwrap(),
        DeliverMode::Call(call.clone())
    );
    // The strict codec still refuses the named bytes.
    assert!(matches!(
        wire_decode::<DeliverMode>(CALL_NAMED),
        Err(e) if typed_error_contract::matches(&e, Expected::InvalidIdentifier)
    ));

    // Call WITH one positional parameter (FilterValue::Int(7) -> {2: 7}):
    // params id 1 is filled; CALL_PARAMS_NUMERIC.len() = 18. Recount (1):
    // 81 03 | 83 | 00 a2"fn" | 01 91 81 02 07 | 02 a4"main" = 2+1+4+5+6 =
    // 18. Recount (2): root 2 + payload header 1 + call pair 4 + params
    // pair 5 + repo pair 6 = 18 bytes for const CALL_PARAMS_NUMERIC.
    let call_params = CallOp {
        params: vec![FilterValue::Int(7)],
        ..call.clone()
    };
    const CALL_PARAMS_NUMERIC_LEN: usize = 18;
    const CALL_PARAMS_NUMERIC: &[u8] = &[
        0x81, 0x03, 0x83, 0x00, 0xa2, b'f', b'n', 0x01, 0x91, 0x81, 0x02, 0x07, 0x02, 0xa4, b'm',
        b'a', b'i', b'n',
    ];
    assert_eq!(
        wire_encode(&DeliverMode::Call(call_params.clone())).unwrap(),
        CALL_PARAMS_NUMERIC
    );
    assert_eq!(CALL_PARAMS_NUMERIC.len(), CALL_PARAMS_NUMERIC_LEN);
    assert_eq!(
        wire_decode::<DeliverMode>(CALL_PARAMS_NUMERIC).unwrap(),
        DeliverMode::Call(call_params.clone())
    );

    // Named bytes with the parameter (named FilterValue::Int is the bare
    // 0x07): CALL_PARAMS_NAMED.len() = 34. Recount (1): 81 a4"call" | 83 |
    // a4"call" a2"fn" | a6"params" 91 07 | a4"repo" a4"main" =
    // 6+1+8+9+10 = 34. Recount (2): 1+5 + 1 + 5+3 + 7+2 + 5+5 = 34 bytes
    // for const CALL_PARAMS_NAMED.
    const CALL_PARAMS_NAMED_LEN: usize = 34;
    const CALL_PARAMS_NAMED: &[u8] = &[
        0x81, 0xa4, b'c', b'a', b'l', b'l', 0x83, 0xa4, b'c', b'a', b'l', b'l', 0xa2, b'f', b'n',
        0xa6, b'p', b'a', b'r', b'a', b'm', b's', 0x91, 0x07, 0xa4, b'r', b'e', b'p', b'o', 0xa4,
        b'm', b'a', b'i', b'n',
    ];
    assert_eq!(
        rmp_serde::to_vec_named(&DeliverMode::Call(call_params)).unwrap(),
        CALL_PARAMS_NAMED
    );
    assert_eq!(CALL_PARAMS_NAMED.len(), CALL_PARAMS_NAMED_LEN);
    assert!(!is_wire_mode());
}

#[test]
fn deliver_mode_call_rejects_malformed_payloads_with_typed_errors() {
    fn reject(bytes: &[u8], expected: Expected) {
        let error =
            wire_decode::<DeliverMode>(bytes).expect_err("invalid frame unexpectedly decoded");
        assert!(
            typed_error_contract::matches(&error, expected),
            "{bytes:02x?} gave {error:?}, expected {expected:?}"
        );
        assert!(!is_wire_mode(), "wire mode must be restored after errors");
    }
    // Undeclared CallOp member id 3 (deny_unknown_fields) -> Decode.
    reject(
        &[
            0x81, 0x03, 0x84, 0x00, 0xa2, b'f', b'n', 0x01, 0x90, 0x02, 0xa4, b'm', b'a', b'i',
            b'n', 0x03, 0x00,
        ],
        Expected::Decode,
    );
    // Wrong member type (integer where the `call` string lives) -> Decode.
    reject(
        &[
            0x81, 0x03, 0x82, 0x00, 0x07, 0x02, 0xa4, b'm', b'a', b'i', b'n',
        ],
        Expected::Decode,
    );
    // Scalar payload where the CallOp struct map lives -> Decode.
    reject(&[0x81, 0x03, 0x07], Expected::Decode);
    // Nil payload -> Decode.
    reject(&[0x81, 0x03, 0xc0], Expected::Decode);
    // Positional (array) payload where the struct map lives ->
    // PositionalStruct (strict_ids.rs positional rejection; not an
    // `Expected` variant).
    let positional = [
        0x81, 0x03, 0x92, 0xa2, b'f', b'n', 0xa4, b'm', b'a', b'i', b'n',
    ];
    assert!(matches!(
        wire_decode::<DeliverMode>(&positional),
        Err(crate::wire::codec::StrictIdsError::PositionalStruct)
    ));
    assert!(!is_wire_mode());
}
