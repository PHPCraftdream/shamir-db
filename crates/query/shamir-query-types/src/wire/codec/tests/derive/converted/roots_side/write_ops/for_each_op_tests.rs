use crate::batch::{BatchLimits, BatchOp, BatchRequest, ForEachOp, QueryEntry, ResultEncoding};
use crate::filter::FilterValue;
use crate::filter::{FieldId, Filter, IdPath};
use crate::read::ReadQuery;
use crate::wire::codec::tests::derive::typed_error_contract::{self, Expected};
use crate::wire::codec::{is_wire_mode, wire_decode, wire_encode};
use shamir_collections::TMap;

/// The BatchRequest subframe aligned with the §B contract (mirrors the
/// redesigned `roots_side/execute_oracle_tests.rs` FRAME C batch): numeric
/// OpSlot 0, member 0 id = fixint 0 (member 1 `name` forbidden), retired
/// member 12 `result_encoding` OMITTED, and the required data-request scope
/// table at member 13 (`[["main", Inc16]]`, Inc bytes `00…0f`).
/// `wire_decode` of these bytes is the positive design oracle below.
/// PRODUCTION MISMATCH: production `BatchRequest` has no `scopes` field and
/// still writes member 12, so the decode oracle is RED until production is
/// fixed (fix wave); the production encoder output is never compared to
/// this golden.
/// The IsNull filter carries the NUMERIC IdPath [21] = 91 15, never the old
/// string key "active".
/// 106 bytes; recount 1: 1+2+2+1+2+4+15+2+1+6+3+41+26 = 106; recount 2: the
/// copied list holds 106 entries and the design frames below must total
/// prefix + exactly these bytes.
const EXECUTE_FRAME_C_BATCH: &[u8] = &[
    0x86, //
    0x00, 0x00, // id = 0 (U)
    0x02, 0xc2, //
    0x07, //
    0x81, 0x00, // numeric slot 0
    0x83, 0x00, 0x81, 0x00, //
    0x82, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x01, 0x82, 0x00, 0x91, 0x00, 0x01,
    0xc2, // select
    0x01, 0xc3, //
    0x03, //
    0x81, 0x09, 0x81, 0x00, 0x91, 0x15, // FieldId(21) numeric IdPath
    0x08, 0xc2, 0x0a, //
    0x8a, 0x00, 0x32, 0x01, 0x0a, 0x02, 0x1e, 0x03, 0xce, 0x00, 0xa0, 0x00, 0x00, 0x04, 0x04, 0x05,
    0xcd, 0x03, 0xe8, 0x06, 0xcd, 0x27, 0x10, 0x07, 0xce, 0x00, 0x0f, 0x42, 0x40, 0x08, 0xce, 0x00,
    0x01, 0x86, 0xa0, 0x09, 0xce, 0x00, 0x0f, 0x42, 0x40, //
    0x0d, // §B member 13: scopes = [["main", Inc16]]
    0x91, 0x92, 0xa4, b'm', b'a', b'i', b'n', 0xc4, 0x10, 0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06,
    0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e, 0x0f,
];

/// The BatchRequest value the copied subframe decodes to, reconstructed from
/// the EXISTING sample shape of `execute_oracle_tests.rs`: its `batch()`
/// helper (lines 150-166) with the single `when_entry()` alias "w"
/// (lines 123-130 + 113-121).
fn frame_c_batch_value() -> BatchRequest {
    let mut queries = TMap::default();
    queries.insert(
        crate::read::OpSlot(0),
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

fn for_each(over: FilterValue) -> ForEachOp {
    ForEachOp {
        over,
        bind_row: crate::read::BindingSlot(0),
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
    // 115 bytes; recount: 1 + 6 + 2 + 106 = 115.
    // Frame B: over = Param("p") = {12: {0: 1}} (6 bytes).
    // 116 bytes; recount: 1 + 8 + 2 + 106 = 116.
    let cases: [(ForEachOp, usize, &[u8]); 2] = [
        (
            for_each(FilterValue::String("x".into())),
            115,
            &[0x83, 0x00, 0x81, 0x05, 0xa1, b'x', 0x01, 0x00, 0x02],
        ),
        (
            for_each(FilterValue::Param {
                slot: crate::read::BindingSlot(1),
            }),
            116,
            &[0x83, 0x00, 0x81, 0x0c, 0x81, 0x00, 0x01, 0x01, 0x00, 0x02],
        ),
    ];
    assert_eq!(cases.len(), 2);
    for (value, len, prefix) in cases {
        // The exact design frame is built from the golden constants: prefix
        // (header + over + bind_row + batch key), then the §B FRAME C
        // subframe verbatim. The defective production encoder is never
        // consulted for the design bytes.
        let mut design = prefix.to_vec();
        design.extend_from_slice(EXECUTE_FRAME_C_BATCH);
        assert_eq!(design.len(), len, "hand-count mismatch");
        // DESIGN ORACLE: the exact §B design frame must decode POSITIVELY.
        // RED under the current production decoder (nested BatchRequest
        // cannot yet accept scopes member 13 / member-12 retirement /
        // member-1 skip) — the documented production mismatch, kept until
        // the fix wave lands.
        assert!(
            wire_decode::<ForEachOp>(&design).is_ok(),
            "PRODUCTION MISMATCH: ForEachOp cannot decode the §B design frame until nested BatchRequest gains scopes member 13, drops retired member 12, stops skipping member 1"
        );
        // Named form is refused because its nested batch contains numeric-only slots.
        assert!(rmp_serde::to_vec_named(&value).is_err());
        assert!(!is_wire_mode());
    }
    let named = [
        0x81, 0xa8, b'f', b'o', b'r', b'_', b'e', b'a', b'c', b'h', 0x80,
    ];
    assert!(rmp_serde::from_slice::<ForEachOp>(&named).is_err());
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
    // PRODUCTION-VALID BASE: the current typed decoder cannot yet accept
    // the §B design subframe, so the malformed-frame tests below are
    // anchored on a frame the CURRENT production encoder/decoder does
    // roundtrip: the encoded production `frame_c_batch_value()` nested at
    // ForEachOp member 2 (re-anchor on EXECUTE_FRAME_C_BATCH once the fix
    // wave lands). The production encoder output is used only as a base —
    // never compared to a golden.
    let batch_base = wire_encode(&frame_c_batch_value()).unwrap();
    // Over = String("x") prefix: 00 81 05 a1"x" 01 00 02 (8 bytes after the
    // struct map header).
    const STRING_PREFIX: &[u8] = &[0x00, 0x81, 0x05, 0xa1, b'x', 0x01, 0x00, 0x02];
    // Unknown member: declared ids are 0 over, 1 bind_row, 2 batch — id 3 is
    // UNDECLARED and the struct is deny_unknown_fields -> Decode. The frame
    // carries the COMPLETE valid members and appends the undeclared
    // {3: nil} pair (header grows 0x83 -> 0x84): 1 + 8 + batch + 2 bytes.
    let mut unknown = vec![0x84];
    unknown.extend_from_slice(STRING_PREFIX);
    unknown.extend_from_slice(&batch_base);
    unknown.extend_from_slice(&[0x03, 0xc0]);
    assert_eq!(
        unknown.len(),
        1 + STRING_PREFIX.len() + batch_base.len() + 2
    );
    assert_rejected(&unknown, Expected::Decode);
    // Wrong member type: string where numeric bind_row (id 1) lives. The
    // earlier members are valid: the map visits {0: over, 2: batch} first
    // and the wrong-typed id-1 string LAST (map order may put id 2 before
    // id 1) -> Decode (rmp-serde scalar type mismatch; the FK wrong-member
    // precedent). 1 + 6 + batch + 3 bytes:
    // 83 00 81 05 a1"x" 02 <batch> 01 a1"p".
    let mut wrong_bind = vec![0x83];
    wrong_bind.extend_from_slice(&[0x00, 0x81, 0x05, 0xa1, b'x', 0x02]);
    wrong_bind.extend_from_slice(&batch_base);
    wrong_bind.extend_from_slice(&[0x01, 0xa1, b'p']);
    assert_eq!(wrong_bind.len(), 1 + 6 + batch_base.len() + 3);
    assert_rejected(&wrong_bind, Expected::Decode);
    // Trailing bytes after a valid frame -> Decode.
    let mut trailing = vec![0x83];
    trailing.extend_from_slice(STRING_PREFIX);
    trailing.extend_from_slice(&batch_base);
    trailing.push(0xff);
    assert_rejected(&trailing, Expected::Decode);
    // A scalar where the struct map is expected -> Decode.
    assert_rejected(&[0xc0], Expected::Decode);
}
