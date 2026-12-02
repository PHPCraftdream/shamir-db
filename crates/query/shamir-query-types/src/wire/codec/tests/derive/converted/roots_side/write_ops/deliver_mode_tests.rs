use crate::batch::{BatchLimits, BatchOp, BatchRequest, QueryEntry, ResultEncoding, SubBatchOp};
use crate::filter::Filter;
use crate::read::ReadQuery;
use crate::subscribe::DeliverMode;
use crate::wire::codec::tests::derive::typed_error_contract::{self, Expected};
use crate::wire::codec::{is_wire_mode, wire_decode, wire_encode};
use shamir_collections::TMap;
use shamir_types::types::value::QueryValue;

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
        "w".to_string(),
        QueryEntry {
            op: BatchOp::Read(ReadQuery::new("users")),
            return_result: true,
            after: Vec::new(),
            when: Some(Filter::IsNull {
                field: vec!["active".into()],
            }),
            abort_on_skip: false,
        },
    );
    BatchRequest {
        id: QueryValue::Null,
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
