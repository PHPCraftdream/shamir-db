use crate::batch::{BatchLimits, BatchOp, BatchRequest, ForEachOp, QueryEntry, ResultEncoding};
use crate::filter::FilterValue;
use crate::filter::{FieldId, Filter, IdPath};
use crate::read::ReadQuery;
use crate::wire::codec::tests::derive::typed_error_contract::{self, Expected};
use crate::wire::codec::{is_wire_mode, wire_decode, wire_encode};
use shamir_collections::TMap;
use shamir_types::types::value::QueryValue;

/// The BatchRequest subframe copied BYTE-FOR-BYTE from the existing numeric
/// execute golden: `roots_side/execute_oracle_tests.rs` fn `frame_c_numeric`
/// (lines 589-611), `frame_c_numeric()[11..]` — the full FRAME C batch
/// (89 bytes; root + Execute payload prefix is 11 bytes). It composes the
/// existing goldens READ_QUERY_PLAIN_NUMERIC (298-300),
/// FILTER_IS_NULL_NUMERIC (304-306) and LIMITS_NUMERIC (207-219).
/// 89 bytes; recount 1: 1+2+2+1+3+4+15+2+1+12+3+41+2 = 89; recount 2: the
/// copied list holds 89 entries and the reconstructed value below must
/// encode back to exactly these bytes.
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
/// (lines 123-130 + 113-121).
fn frame_c_batch_value() -> BatchRequest {
    let mut queries = TMap::default();
    queries.insert(
        crate::read::OpSlot(2),
        QueryEntry {
            op: BatchOp::Read(ReadQuery::new("users")),
            return_result: true,
            after: Vec::new(),
            when: Some(Filter::IsNull {
                field: IdPath::new(vec![FieldId::new(21).unwrap()]).unwrap(),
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

fn for_each(over: FilterValue) -> ForEachOp {
    ForEachOp {
        over,
        bind_row: "row".into(),
        batch: frame_c_batch_value(),
    }
}

#[test]
fn for_each_op_exact_numeric_bytes_cover_the_over_hole_shapes() {
    // Numeric ForEachOp: field ids 0 over, 1 bind_row, 2 batch (the
    // `for_each` wire rename only affects the NAMED key; the numeric form
    // uses the declaration index 2). The nested batch bytes are the EXISTING
    // execute FRAME C golden subframe, never a hand-invented frame.
    // Frame A: over = String("x") = {5: a"x"} (4 bytes).
    // 101 bytes; recount 1: 1 header + (1 + 4) + (1 + 4) + (1 + 89) = 101;
    // recount 2: [00 + 81 05 a1"x" = 5] + [01 + a3"row" = 5] + [02 + 89 = 90].
    // Frame B: over = Param("p") = {12: {0: a"p"}} (6 bytes).
    // 103 bytes; recount 1: 1 + (1 + 6) + 5 + 90 = 103; recount 2:
    // [00 + 81 0c 81 00 a1"p" = 7] + [01 + a3"row" = 5] + [02 + 89 = 90].
    let cases: [(ForEachOp, usize, &[u8]); 2] = [
        (
            for_each(FilterValue::String("x".into())),
            101,
            &[
                0x83, 0x00, 0x81, 0x05, 0xa1, b'x', 0x01, 0xa3, b'r', b'o', b'w', 0x02,
            ],
        ),
        (
            for_each(FilterValue::Param {
                slot: crate::read::BindingSlot(1),
            }),
            103,
            &[
                0x83, 0x00, 0x81, 0x0c, 0x81, 0x00, 0x01, 0x01, 0xa3, b'r', b'o', b'w', 0x02,
            ],
        ),
    ];
    assert_eq!(cases.len(), 2);
    for (value, len, prefix) in cases {
        let golden = wire_encode(&value).unwrap();
        // Prefix (header + over + bind_row + batch key), then the golden
        // FRAME C batch subframe verbatim.
        assert_eq!(&golden[..prefix.len()], prefix);
        assert_eq!(&golden[prefix.len()..], EXECUTE_FRAME_C_BATCH);
        assert_eq!(golden.len(), len, "hand-count mismatch");
        assert_eq!(wire_decode::<ForEachOp>(&golden).unwrap(), value);
        // Named behaviour untouched: the NAMED form uses the `for_each`
        // rename and carries the `over` marker verbatim.
        let named = rmp_serde::to_vec_named(&value).unwrap();
        assert_eq!(rmp_serde::from_slice::<ForEachOp>(&named).unwrap(), value);
        assert!(!is_wire_mode());
    }
    let named = rmp_serde::to_vec_named(&for_each(FilterValue::String("x".into()))).unwrap();
    assert!(named.windows(8).any(|w| w == &b"for_each"[..]));
}

fn assert_rejected(bytes: &[u8], expected: Expected) {
    let error = wire_decode::<ForEachOp>(bytes).expect_err("invalid frame unexpectedly decoded");
    assert!(
        typed_error_contract::matches(&error, expected),
        "{bytes:02x?} gave {error:?}, expected {expected:?}"
    );
    assert!(!is_wire_mode(), "wire mode must be restored after errors");
}

#[test]
fn for_each_op_rejects_frames_with_derived_decode_classes() {
    // Unknown member: declared ids are 0 over, 1 bind_row, 2 batch — id 3 is
    // UNDECLARED and the struct is deny_unknown_fields -> Decode. The frame
    // carries the COMPLETE valid members (0 over, 1 bind_row, 2 batch = the
    // FRAME C golden) and only appends the undeclared {3: nil} pair (header
    // grows 0x83 -> 0x84): 1 + 5 + 5 + 90 + 2 = 103 bytes.
    let mut unknown = vec![0x84];
    unknown.extend_from_slice(&[
        0x00, 0x81, 0x05, 0xa1, b'x', 0x01, 0xa3, b'r', b'o', b'w', 0x02,
    ]);
    unknown.extend_from_slice(EXECUTE_FRAME_C_BATCH);
    unknown.extend_from_slice(&[0x03, 0xc0]);
    assert_eq!(unknown.len(), 103);
    assert_rejected(&unknown, Expected::Decode);
    // Wrong member type: uint where the bind_row string (id 1) lives. The
    // earlier members are valid: the map visits {0: over, 2: batch} first
    // and the wrong-typed id-1 uint LAST (map order may put id 2 before
    // id 1) -> Decode (rmp-serde scalar type mismatch; the FK wrong-member
    // precedent). 1 + 5 + 90 + 2 = 98 bytes:
    // 83 00 81 05 a1"x" 02 <batch> 01 00.
    let mut wrong_bind = vec![0x83];
    wrong_bind.extend_from_slice(&[0x00, 0x81, 0x05, 0xa1, b'x', 0x02]);
    wrong_bind.extend_from_slice(EXECUTE_FRAME_C_BATCH);
    wrong_bind.extend_from_slice(&[0x01, 0x00]);
    assert_eq!(wrong_bind.len(), 98);
    assert_rejected(&wrong_bind, Expected::Decode);
    // Trailing bytes after a valid frame -> Decode.
    let mut trailing = vec![0x83];
    trailing.extend_from_slice(&[
        0x00, 0x81, 0x05, 0xa1, b'x', 0x01, 0xa3, b'r', b'o', b'w', 0x02,
    ]);
    trailing.extend_from_slice(EXECUTE_FRAME_C_BATCH);
    trailing.push(0xff);
    assert_rejected(&trailing, Expected::Decode);
    // A scalar where the struct map is expected -> Decode.
    assert_rejected(&[0xc0], Expected::Decode);
}
