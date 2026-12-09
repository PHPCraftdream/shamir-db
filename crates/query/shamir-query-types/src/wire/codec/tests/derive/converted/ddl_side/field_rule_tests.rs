//! Focused codec tests for the manually-implemented `FieldRuleDto` wire pair.
//!
//! The DTO (`crates/query/shamir-query-types/src/admin/types/db/schema_ops.rs`)
//! branches on wire mode: named mode re-emits the legacy flattened encoding
//! (`FieldRuleNamed`), wire mode emits a flat numeric dictionary whose ids
//! follow the `FieldRuleWire` declaration order (0..20). Every golden byte
//! sequence below is hand-derived from the declarations and serde attrs;
//! nothing is generated from the encoder.
//!
//! Effective `FieldRuleWire` id order (verified from the definition):
//! path=0, type=1, keyset_safe=2, required=3, nullable=4, unsigned=5,
//! min=6, max=7, len=8, max_len=9, min_len=10, one_of=11, default=12,
//! array_of=13, scalar=14, format=15, compare=16, foreign_key=17,
//! unique=18, auto_now=19, auto_now_add=20.
//!
//! Numeric nested forms actually present (checked against the source, no
//! BLOCKED ratchet needed): `NumDto` (derive `WireCodec`, `Int(5)` →
//! `{0:5}`), `FilterValue` (hand `wire` module, `Int(42)` → `{2:42}`),
//! `CompareDto` / `ForeignKeyDto` (plain adapter-indexed structs),
//! `FkAction` unit enum (derived snake_case; unit ids are declaration
//! indices; `NoAction` skipped from the wire), `QueryValue` (dynamic
//! user-data, encodes identically in both modes).

use crate::admin::{CompareDto, ConstraintsDto, FieldRuleDto, FkAction, ForeignKeyDto, NumDto};
use crate::filter::FilterValue;
use crate::wire::codec::tests::derive::typed_error_contract::{self, Expected};
use crate::wire::codec::{is_wire_mode, wire_decode, wire_encode, StrictIdsError};
use shamir_types::types::value::QueryValue;

// ── shared fixtures ─────────────────────────────────────────────────────────

/// The simple rule whose named bytes are pinned by
/// `constraints_dto_tests.rs:38-57` (`field_rule_keeps_flat_serialization_bytes`).
fn simple_rule() -> FieldRuleDto {
    FieldRuleDto {
        path: vec!["name".to_string()],
        r#type: "string".to_string(),
        constraints: ConstraintsDto {
            required: Some(true),
            min_len: Some(2),
            ..ConstraintsDto::default()
        },
        keyset_safe: false,
    }
}

/// Fully populated: every optional constraint `Some`, `keyset_safe`,
/// `auto_now`, `auto_now_add` all `true`. Numeric wire map has 21 entries
/// (ids 0..20), hence the `map16` header `de 00 15`.
fn full_rule() -> FieldRuleDto {
    FieldRuleDto {
        path: vec!["a".to_string()],
        r#type: "int".to_string(),
        constraints: ConstraintsDto {
            required: Some(true),
            nullable: Some(false),
            unsigned: Some(true),
            min: Some(NumDto::Int(5)),
            max: Some(NumDto::Int(9)),
            len: Some(3),
            max_len: Some(7),
            min_len: Some(1),
            one_of: Some(vec![QueryValue::Int(1), QueryValue::Str("x".to_string())]),
            default: Some(FilterValue::Int(42)),
            array_of: Some("int".to_string()),
            scalar: Some("s".to_string()),
            format: Some("uuid".to_string()),
            compare: Some(CompareDto {
                other: vec!["b".to_string()],
                op: ">".to_string(),
            }),
            foreign_key: Some(ForeignKeyDto {
                ref_table: "t".to_string(),
                ref_field: "c".to_string(),
                on_delete: FkAction::Restrict,
                on_update: FkAction::NoAction,
            }),
            unique: Some(true),
            auto_now: true,
            auto_now_add: true,
        },
        keyset_safe: true,
    }
}

/// Hand-derived named bytes of [`simple_rule`] — the literal pinned by
/// `constraints_dto_tests.rs:38-57`, kept verbatim as the named oracle.
const SIMPLE_NAMED: &[u8] =
    b"\x84\xa4path\x91\xa4name\xa4type\xa6string\xa8required\xc3\xa7min_len\x02";

/// Hand-derived numeric bytes of [`simple_rule`]: fixmap4 with ids
/// 0 (path), 1 (type), 3 (required), 10 (min_len). `keyset_safe` (id 2)
/// and every other optional are skipped (`false` / `None`).
const SIMPLE_NUMERIC: &[u8] = &[
    0x84, //
    0x00, 0x91, 0xa4, 0x6e, 0x61, 0x6d, 0x65, // path: ["name"]
    0x01, 0xa6, 0x73, 0x74, 0x72, 0x69, 0x6e, 0x67, // type: "string"
    0x03, 0xc3, // required: true
    0x0a, 0x02, // min_len: 2
];

/// Hand-derived numeric bytes: `path:["name"]`, `type:"string"`, default
/// constraints otherwise, with `keyset_safe=true` (id 2) and
/// `min=Some(NumDto::Int(5))` (id 6, nested `NumDto` wire `{0:5}`).
/// fixmap4, 22 bytes; ids 3,4,5 and 7..10 remain unused holes.
const KEYSET_MIN_NUMERIC: &[u8] = &[
    0x84, //
    0x00, 0x91, 0xa4, 0x6e, 0x61, 0x6d, 0x65, // path: ["name"]
    0x01, 0xa6, 0x73, 0x74, 0x72, 0x69, 0x6e, 0x67, // type: "string"
    0x02, 0xc3, // keyset_safe: true
    0x06, 0x81, 0x00, 0x05, // min: NumDto::Int(5) = {0:5}
];

/// Hand-derived minimal numeric bytes (10 bytes): only path (0) and type (1). All
/// optional constraints decode to `None`, flags to `false`; ids 2..20 are
/// left unused by the omission.
const MINIMAL_NUMERIC: &[u8] = &[
    0x82, //
    0x00, 0x91, 0xa1, 0x61, // path: ["a"]
    0x01, 0xa3, 0x69, 0x6e, 0x74, // type: "int"
];

/// Hand-derived named bytes of [`full_rule`] (261 bytes). Key order follows
/// `FieldRuleNamed`: `path`, `type`, the flattened `ConstraintsDto` in its
/// declaration order, then `keyset_safe`. Every `Some`/`true` field is
/// present (21 entries → `map16`). Nested named forms: `NumDto` untagged →
/// bare int; `FilterValue::Int(42)` untagged → `2a`; `QueryValue` dynamic;
/// `CompareDto`/`ForeignKeyDto` named string-key maps; `FkAction` snake_case
/// string with `no_action` skipped (`on_update` absent).
const FULL_NAMED: &[u8] = &[
    0xde, 0x00, 0x15, // map16, 21 entries
    // id — named key: value
    0xa4, 0x70, 0x61, 0x74, 0x68, 0x91, 0xa1, 0x61, // "path": ["a"]
    0xa4, 0x74, 0x79, 0x70, 0x65, 0xa3, 0x69, 0x6e, 0x74, // "type": "int"
    0xa8, 0x72, 0x65, 0x71, 0x75, 0x69, 0x72, 0x65, 0x64, 0xc3, // "required": true
    0xa8, 0x6e, 0x75, 0x6c, 0x6c, 0x61, 0x62, 0x6c, 0x65, 0xc2, // "nullable": false
    0xa8, 0x75, 0x6e, 0x73, 0x69, 0x67, 0x6e, 0x65, 0x64, 0xc3, // "unsigned": true
    0xa3, 0x6d, 0x69, 0x6e, 0x05, // "min": 5
    0xa3, 0x6d, 0x61, 0x78, 0x09, // "max": 9
    0xa3, 0x6c, 0x65, 0x6e, 0x03, // "len": 3
    0xa7, 0x6d, 0x61, 0x78, 0x5f, 0x6c, 0x65, 0x6e, 0x07, // "max_len": 7
    0xa7, 0x6d, 0x69, 0x6e, 0x5f, 0x6c, 0x65, 0x6e, 0x01, // "min_len": 1
    0xa6, 0x6f, 0x6e, 0x65, 0x5f, 0x6f, 0x66, 0x92, 0x01, 0xa1, 0x78, // "one_of": [1, "x"]
    0xa7, 0x64, 0x65, 0x66, 0x61, 0x75, 0x6c, 0x74, 0x2a, // "default": 42
    0xa8, 0x61, 0x72, 0x72, 0x61, 0x79, 0x5f, 0x6f, 0x66, 0xa3, 0x69, 0x6e,
    0x74, // "array_of": "int"
    0xa6, 0x73, 0x63, 0x61, 0x6c, 0x61, 0x72, 0xa1, 0x73, // "scalar": "s"
    0xa6, 0x66, 0x6f, 0x72, 0x6d, 0x61, 0x74, 0xa4, 0x75, 0x75, 0x69,
    0x64, // "format": "uuid"
    0xa7, 0x63, 0x6f, 0x6d, 0x70, 0x61, 0x72, 0x65, 0x82, 0xa5, 0x6f, 0x74, 0x68, 0x65, 0x72, 0x91,
    0xa1, 0x62, 0xa2, 0x6f, 0x70, 0xa1, 0x3e, // "compare": {"other":["b"],"op":">"}
    0xab, 0x66, 0x6f, 0x72, 0x65, 0x69, 0x67, 0x6e, 0x5f, 0x6b, 0x65, 0x79, 0x83, 0xa9, 0x72, 0x65,
    0x66, 0x5f, 0x74, 0x61, 0x62, 0x6c, 0x65, 0xa1, 0x74, 0xa9, 0x72, 0x65, 0x66, 0x5f, 0x66, 0x69,
    0x65, 0x6c, 0x64, 0xa1, 0x63, 0xa9, 0x6f, 0x6e, 0x5f, 0x64, 0x65, 0x6c, 0x65, 0x74, 0x65, 0xa8,
    0x72, 0x65, 0x73, 0x74, 0x72, 0x69, 0x63,
    0x74, // "foreign_key": {"ref_table":"t","ref_field":"c","on_delete":"restrict"} (on_update: no_action skipped)
    0xa6, 0x75, 0x6e, 0x69, 0x71, 0x75, 0x65, 0xc3, // "unique": true
    0xa8, 0x61, 0x75, 0x74, 0x6f, 0x5f, 0x6e, 0x6f, 0x77, 0xc3, // "auto_now": true
    0xac, 0x61, 0x75, 0x74, 0x6f, 0x5f, 0x6e, 0x6f, 0x77, 0x5f, 0x61, 0x64, 0x64,
    0xc3, // "auto_now_add": true
    0xab, 0x6b, 0x65, 0x79, 0x73, 0x65, 0x74, 0x5f, 0x73, 0x61, 0x66, 0x65,
    0xc3, // "keyset_safe": true
];

/// Hand-derived numeric bytes of [`full_rule`] (82 bytes = `de 00 15` header
/// + 79 field bytes).
///
/// Ascending ids 0..20, all 21 present (every `Option` is `Some`, every flag
/// `true`), hence the `map16` header. Nested numeric forms:
/// `NumDto::Int` → `{0:v}`; `FilterValue::Int(42)` → one-entry payload map
/// `{2:2a}` (`81 02 2a`); `QueryValue` dynamic; `CompareDto` adapter-indexed
/// `{0:[other],1:op}`; `ForeignKeyDto` `{0:ref_table,1:ref_field,2:on_delete}`
/// with `on_update: NoAction` (unit id 0) skipped; `FkAction::Restrict` unit
/// id 1 → `01`.
const FULL_NUMERIC: &[u8] = &[
    0xde, 0x00, 0x15, // map16, 21 entries
    0x00, 0x91, 0xa1, 0x61, // 0 path: ["a"]
    0x01, 0xa3, 0x69, 0x6e, 0x74, // 1 type: "int"
    0x02, 0xc3, // 2 keyset_safe: true
    0x03, 0xc3, // 3 required: true
    0x04, 0xc2, // 4 nullable: false
    0x05, 0xc3, // 5 unsigned: true
    0x06, 0x81, 0x00, 0x05, // 6 min: {0:5}
    0x07, 0x81, 0x00, 0x09, // 7 max: {0:9}
    0x08, 0x03, // 8 len: 3
    0x09, 0x07, // 9 max_len: 7
    0x0a, 0x01, // 10 min_len: 1
    0x0b, 0x92, 0x01, 0xa1, 0x78, // 11 one_of: [1, "x"]
    0x0c, 0x81, 0x02, 0x2a, // 12 default: {2:42} (one-entry FilterValue payload map)
    0x0d, 0xa3, 0x69, 0x6e, 0x74, // 13 array_of: "int"
    0x0e, 0xa1, 0x73, // 14 scalar: "s"
    0x0f, 0xa4, 0x75, 0x75, 0x69, 0x64, // 15 format: "uuid"
    0x10, 0x82, 0x00, 0x91, 0xa1, 0x62, 0x01, 0xa1, 0x3e, // 16 compare: {0:["b"],1:">"}
    0x11, 0x83, 0x00, 0xa1, 0x74, 0x01, 0xa1, 0x63, 0x02,
    0x01, // 17 foreign_key: {0:"t",1:"c",2:Restrict}
    0x12, 0xc3, // 18 unique: true
    0x13, 0xc3, // 19 auto_now: true
    0x14, 0xc3, // 20 auto_now_add: true
];

// ── A. named exact bytes ────────────────────────────────────────────────────

/// The pinned named fixture (`constraints_dto_tests.rs:38-57`), kept
/// verbatim, round-tripping through the manual pair's named branch.
#[test]
fn field_rule_named_fixture_round_trips() {
    let rule = simple_rule();
    let mut failures: Vec<String> = Vec::new();

    match rmp_serde::to_vec_named(&rule) {
        Ok(named) if named == SIMPLE_NAMED => {}
        Ok(named) => failures.push(format!(
            "encode: {named:02x?} != pinned {SIMPLE_NAMED:02x?}"
        )),
        Err(error) => failures.push(format!("encode failed: {error:?}")),
    }
    match rmp_serde::from_slice::<FieldRuleDto>(SIMPLE_NAMED) {
        Ok(decoded) if decoded == rule => {}
        Ok(decoded) => failures.push(format!(
            "decode of {SIMPLE_NAMED:02x?} gave {decoded:?}, expected {rule:?}"
        )),
        Err(error) => failures.push(format!("decode of {SIMPLE_NAMED:02x?} failed: {error:?}")),
    }
    match rmp_serde::from_slice::<FieldRuleDto>(SIMPLE_NAMED) {
        Ok(decoded) => match rmp_serde::to_vec_named(&decoded) {
            Ok(named) if named == SIMPLE_NAMED => {}
            Ok(named) => failures.push(format!(
                "re-encode of decoded gave {named:02x?} != pinned {SIMPLE_NAMED:02x?}"
            )),
            Err(error) => failures.push(format!("re-encode of decoded failed: {error:?}")),
        },
        Err(error) => failures.push(format!(
            "re-encode skipped: decode of {SIMPLE_NAMED:02x?} failed: {error:?}"
        )),
    }
    if is_wire_mode() {
        failures.push("wire mode must be false in named tests".to_string());
    }

    assert!(
        failures.is_empty(),
        "named fixture failures:\n{}",
        failures.join("\n")
    );
}

/// Fully populated rule against a hand-derived named literal.
#[test]
fn field_rule_named_full_literal_round_trips() {
    let rule = full_rule();
    let mut failures: Vec<String> = Vec::new();

    match rmp_serde::to_vec_named(&rule) {
        Ok(named) if named == FULL_NAMED => {}
        Ok(named) => failures.push(format!("encode: {named:02x?} != golden {FULL_NAMED:02x?}")),
        Err(error) => failures.push(format!("encode failed: {error:?}")),
    }
    match rmp_serde::from_slice::<FieldRuleDto>(FULL_NAMED) {
        Ok(decoded) if decoded == rule => {}
        Ok(decoded) => failures.push(format!(
            "decode of {FULL_NAMED:02x?} gave {decoded:?}, expected {rule:?}"
        )),
        Err(error) => failures.push(format!("decode of {FULL_NAMED:02x?} failed: {error:?}")),
    }
    match rmp_serde::from_slice::<FieldRuleDto>(FULL_NAMED) {
        Ok(decoded) => match rmp_serde::to_vec_named(&decoded) {
            Ok(named) if named == FULL_NAMED => {}
            Ok(named) => failures.push(format!(
                "re-encode of decoded gave {named:02x?} != golden {FULL_NAMED:02x?}"
            )),
            Err(error) => failures.push(format!("re-encode of decoded failed: {error:?}")),
        },
        Err(error) => failures.push(format!(
            "re-encode skipped: decode of {FULL_NAMED:02x?} failed: {error:?}"
        )),
    }
    if is_wire_mode() {
        failures.push("wire mode must be false in named tests".to_string());
    }

    assert!(
        failures.is_empty(),
        "named full-literal failures:\n{}",
        failures.join("\n")
    );
}

// ── B. numeric bytes hand-derived ───────────────────────────────────────────

#[test]
fn field_rule_numeric_simple_oracles_round_trip() {
    let mut failures: Vec<String> = Vec::new();

    // Case 1: the simple rule — ids 0,1,3,10.
    match wire_encode(&simple_rule()) {
        Ok(encoded) => {
            if encoded.as_slice() != SIMPLE_NUMERIC {
                failures.push(format!(
                    "simple: encoded {encoded:02x?} != golden {SIMPLE_NUMERIC:02x?}"
                ));
            }
        }
        Err(error) => failures.push(format!("simple: encoding failed: {error:?}")),
    }
    match wire_decode::<FieldRuleDto>(SIMPLE_NUMERIC) {
        Ok(decoded) if decoded == simple_rule() => {}
        Ok(decoded) => failures.push(format!(
            "simple: decode of {SIMPLE_NUMERIC:02x?} gave {decoded:?}, expected {:?}",
            simple_rule()
        )),
        Err(error) => failures.push(format!(
            "simple: decode of {SIMPLE_NUMERIC:02x?} failed: {error:?}"
        )),
    }

    // Case 2: keyset_safe=true + min=Some(NumDto::Int(5)) — ids 0,1,2,6.
    // A fresh rule (not the simple rule mutated): every other constraint is
    // at its default, so ids 3 and 10 are skipped, matching the golden.
    let rule = FieldRuleDto {
        path: vec!["name".to_string()],
        r#type: "string".to_string(),
        constraints: ConstraintsDto {
            min: Some(NumDto::Int(5)),
            ..ConstraintsDto::default()
        },
        keyset_safe: true,
    };
    match wire_encode(&rule) {
        Ok(encoded) => {
            if encoded.as_slice() != KEYSET_MIN_NUMERIC {
                failures.push(format!(
                    "keyset+min: encoded {encoded:02x?} != golden {KEYSET_MIN_NUMERIC:02x?}"
                ));
            }
        }
        Err(error) => failures.push(format!("keyset+min: encoding failed: {error:?}")),
    }
    match wire_decode::<FieldRuleDto>(KEYSET_MIN_NUMERIC) {
        Ok(decoded) if decoded == rule => {}
        Ok(decoded) => failures.push(format!(
            "keyset+min: decode of {KEYSET_MIN_NUMERIC:02x?} gave {decoded:?}, expected {rule:?}"
        )),
        Err(error) => failures.push(format!(
            "keyset+min: decode of {KEYSET_MIN_NUMERIC:02x?} failed: {error:?}"
        )),
    }

    assert!(
        failures.is_empty(),
        "numeric simple oracle failures:\n{}",
        failures.join("\n")
    );
}

// ── C. fully populated numeric round-trip + absent-option semantics ─────────

#[test]
fn field_rule_numeric_full_round_trip_and_absence() {
    let rule = full_rule();
    let mut failures: Vec<String> = Vec::new();

    match wire_encode(&rule) {
        Ok(numeric) => {
            if numeric != FULL_NUMERIC {
                failures.push(format!(
                    "full encode: {numeric:02x?} != golden {FULL_NUMERIC:02x?}"
                ));
            }
            // 21 entries (ids 0..20) → map16 header, not fixmap.
            if numeric.len() < 3 || numeric[..3] != [0xde, 0x00, 0x15] {
                failures.push(format!(
                    "full encode header (first 3 of {numeric:02x?}) != [0xde, 0x00, 0x15]"
                ));
            }
        }
        Err(error) => failures.push(format!("full encode failed: {error:?}")),
    }
    match wire_decode::<FieldRuleDto>(FULL_NUMERIC) {
        Ok(decoded) if decoded == rule => {}
        Ok(decoded) => failures.push(format!(
            "full decode of {FULL_NUMERIC:02x?} gave {decoded:?}, expected {rule:?}"
        )),
        Err(error) => failures.push(format!(
            "full decode of {FULL_NUMERIC:02x?} failed: {error:?}"
        )),
    }

    // Absent options decode as None and the omission leaves their ids
    // unused: the minimal map only carries ids 0 and 1 — every optional
    // constraint is None and every flag false, and no id in 2..20 was
    // consumed to reach them.
    let minimal_expected = FieldRuleDto {
        path: vec!["a".to_string()],
        r#type: "int".to_string(),
        constraints: ConstraintsDto::default(),
        keyset_safe: false,
    };
    match wire_decode::<FieldRuleDto>(MINIMAL_NUMERIC) {
        Ok(minimal) if minimal == minimal_expected => {}
        Ok(minimal) => failures.push(format!(
            "minimal decode of {MINIMAL_NUMERIC:02x?} gave {minimal:?}, expected {minimal_expected:?}"
        )),
        Err(error) => failures.push(format!(
            "minimal decode of {MINIMAL_NUMERIC:02x?} failed: {error:?}"
        )),
    }
    // The simple case shows the complementary fact: when present, id 10
    // (min_len) is used and earlier-skipped ids (2..9) stay holes.
    match wire_decode::<FieldRuleDto>(SIMPLE_NUMERIC) {
        Ok(simple) => {
            if simple.constraints.min_len != Some(2) {
                failures.push(format!(
                    "simple: min_len is {:?}, expected Some(2)",
                    simple.constraints.min_len
                ));
            }
            if simple.constraints.required != Some(true) {
                failures.push(format!(
                    "simple: required is {:?}, expected Some(true)",
                    simple.constraints.required
                ));
            }
            if simple.constraints.min.is_some() {
                failures.push(format!(
                    "simple: min is {:?}, expected None",
                    simple.constraints.min
                ));
            }
            if simple.keyset_safe {
                failures.push("simple: keyset_safe must be false".to_string());
            }
        }
        Err(error) => failures.push(format!(
            "simple decode of {SIMPLE_NUMERIC:02x?} failed: {error:?}"
        )),
    }
    if is_wire_mode() {
        failures.push("wire mode must be false after the round trip".to_string());
    }

    assert!(
        failures.is_empty(),
        "full numeric round-trip failures:\n{}",
        failures.join("\n")
    );
}

// ── D. numeric vs named From equivalence ────────────────────────────────────

/// Decoding the fully populated numeric bytes and the same rule's named
/// bytes must yield equal `FieldRuleDto` values (single `From`-shaped
/// conversion from `FieldRuleWire` feeds both branches).
#[test]
fn field_rule_numeric_and_named_decode_to_equal_dto() {
    let rule = full_rule();
    let mut failures: Vec<String> = Vec::new();

    match rmp_serde::to_vec_named(&rule) {
        Ok(named) if named == FULL_NAMED => {}
        Ok(named) => failures.push(format!(
            "named encode: {named:02x?} != golden {FULL_NAMED:02x?}"
        )),
        Err(error) => failures.push(format!("named encode failed: {error:?}")),
    }

    // Each independent decode runs separately so one failure cannot mask
    // the other's result.
    let numeric_outcome = wire_decode::<FieldRuleDto>(FULL_NUMERIC);
    let named_outcome = rmp_serde::from_slice::<FieldRuleDto>(FULL_NAMED);

    match &numeric_outcome {
        Ok(from_numeric) if *from_numeric == rule => {}
        Ok(from_numeric) => failures.push(format!(
            "numeric decode gave {from_numeric:?}, expected {rule:?}"
        )),
        Err(error) => failures.push(format!(
            "numeric decode of {FULL_NUMERIC:02x?} failed: {error:?}"
        )),
    }
    match &named_outcome {
        Ok(from_named) if *from_named == rule => {}
        Ok(from_named) => failures.push(format!(
            "named decode gave {from_named:?}, expected {rule:?}"
        )),
        Err(error) => failures.push(format!(
            "named decode of {FULL_NAMED:02x?} failed: {error:?}"
        )),
    }
    if let (Ok(from_numeric), Ok(from_named)) = (&numeric_outcome, &named_outcome) {
        if from_numeric != from_named {
            failures.push(format!(
                "numeric decode {from_numeric:?} != named decode {from_named:?}"
            ));
        }
    }
    if is_wire_mode() {
        failures.push("wire mode must be false after the equivalence checks".to_string());
    }

    assert!(
        failures.is_empty(),
        "numeric-vs-named equivalence failures:\n{}",
        failures.join("\n")
    );
}

// ── E. struct-specific malformed wire cases ─────────────────────────────────

/// `FieldRuleDto` is a struct (not the shared enum), so it lists its own
/// typed error cases instead of calling `typed_error_contract::assert_cases`.
/// Categories come from the actual strict decoder:
/// - string map keys hit `StrictIds::deserialize_identifier`'s string
///   rejection → `InvalidIdentifier`;
/// - positional arrays hit the struct `visit_seq` rejection → `PositionalStruct`;
/// - unknown id 21 (0x15) trips `deny_unknown_fields` on `FieldRuleWire`
///   (serde custom error wrapped as `Decode`, exactly `invalid value:
///   integer \`21\`, expected field index 0 <= i < 21`); a repeated id
///   (e.g. id 3 twice) likewise wraps as `Decode` with exactly the
///   `duplicate field \`required\`` message. Both assertions below use exact
///   string equality (à la `codec_toy_tests.rs::exact_error`) so the two
///   diagnostics stay distinct. Both maps carry valid `path`/`type` so no
///   missing-required-field ambiguity can mask the cause.
/// - nil / bare integer top-level values fail `deserialize_struct` shape
///   matching in rmp → `Decode`; trailing bytes fail the length check → `Decode`.
///
/// Local expected-outcome table: the shared `Expected` contract covers the
/// enum-mapped categories only (`PositionalStruct` is struct-specific and is
/// matched directly on `StrictIdsError`).
#[derive(Clone, Copy, Debug)]
enum Outcome {
    Typed(Expected),
    TypedWithMessage(Expected, &'static str),
    PositionalStruct,
}

/// Extract the serde message from a `Decode`-wrapped strict-ids failure.
fn decode_message(error: &StrictIdsError<rmp_serde::decode::Error>) -> Option<String> {
    match error {
        StrictIdsError::Decode(rmp_serde::decode::Error::Syntax(message)) => Some(message.clone()),
        _ => None,
    }
}

/// Valid `path`/`type` prefix shared by the two targeted malformed maps:
/// each otherwise satisfies the required fields, so the failure comes only
/// from the added entry.
const VALID_PATH_TYPE_PREFIX: &[u8] = &[
    0x00, 0x91, 0xa1, 0x61, // path: ["a"]
    0x01, 0xa3, 0x69, 0x6e, 0x74, // type: "int"
];

#[test]
fn field_rule_struct_specific_typed_error_cases() {
    let valid_trailing = {
        let mut bytes = SIMPLE_NUMERIC.to_vec();
        bytes.push(0xff);
        bytes
    };
    // Unknown id 21: fixmap3 with valid path/type plus entry 21 (`true`).
    let mut unknown_id = vec![0x83u8];
    unknown_id.extend_from_slice(VALID_PATH_TYPE_PREFIX);
    unknown_id.extend_from_slice(&[0x15, 0xc3]);
    // Duplicate id 3: fixmap4 with valid path/type then `required` twice.
    let mut duplicate_id = vec![0x84u8];
    duplicate_id.extend_from_slice(VALID_PATH_TYPE_PREFIX);
    duplicate_id.extend_from_slice(&[0x03, 0xc3, 0x03, 0xc2]);
    let cases: &[(&str, &[u8], Outcome)] = &[
        (
            "named string-key map",
            &[
                0x82, 0xa4, 0x70, 0x61, 0x74, 0x68, 0x91, 0xa1, 0x61, // "path": ["a"]
                0xa4, 0x74, 0x79, 0x70, 0x65, 0xa3, 0x69, 0x6e, 0x74, // "type": "int"
            ],
            Outcome::Typed(Expected::InvalidIdentifier),
        ),
        (
            "unknown field id 21",
            &unknown_id,
            Outcome::TypedWithMessage(
                Expected::Decode,
                "invalid value: integer `21`, expected field index 0 <= i < 21",
            ),
        ),
        (
            "positional array struct",
            &[0x92, 0x91, 0xa1, 0x61, 0xa3, 0x69, 0x6e, 0x74],
            Outcome::PositionalStruct,
        ),
        ("nil", &[0xc0], Outcome::Typed(Expected::Decode)),
        ("bare integer", &[0x00], Outcome::Typed(Expected::Decode)),
        (
            "duplicate field id 3",
            &duplicate_id,
            Outcome::TypedWithMessage(Expected::Decode, "duplicate field `required`"),
        ),
        (
            "trailing byte",
            &valid_trailing,
            Outcome::Typed(Expected::Decode),
        ),
    ];

    let mut failures: Vec<String> = Vec::new();
    for &(label, bytes, outcome) in cases {
        match wire_decode::<FieldRuleDto>(bytes) {
            Ok(decoded) => failures.push(format!(
                "{label}: {bytes:02x?} unexpectedly decoded to {decoded:?}"
            )),
            Err(error) => {
                let matched = match outcome {
                    Outcome::Typed(expected) => typed_error_contract::matches(&error, expected),
                    Outcome::TypedWithMessage(expected, exact) => {
                        typed_error_contract::matches(&error, expected)
                            && decode_message(&error).is_some_and(|message| {
                                if message == exact {
                                    true
                                } else {
                                    failures.push(format!(
                                        "{label}: message {message:?} != expected {exact:?}"
                                    ));
                                    false
                                }
                            })
                    }
                    Outcome::PositionalStruct => {
                        matches!(error, StrictIdsError::PositionalStruct)
                    }
                };
                if !matched {
                    failures.push(format!(
                        "{label}: {bytes:02x?} gave {error:?}, expected {outcome:?}"
                    ));
                }
            }
        }
        if is_wire_mode() {
            failures.push(format!("{label}: wire mode still true after error"));
        }
    }

    // Explicitly re-run the unknown id 21 case in the same collected pass,
    // with its own category and wire-mode-restoration checks.
    match wire_decode::<FieldRuleDto>(&unknown_id) {
        Ok(_) => failures.push("unknown id 21 (explicit): unexpectedly decoded".to_string()),
        Err(StrictIdsError::Decode(rmp_serde::decode::Error::Syntax(message))) => {
            let exact = "invalid value: integer `21`, expected field index 0 <= i < 21";
            if message != exact {
                failures.push(format!(
                    "unknown id 21 (explicit): message {message:?} != {exact:?}"
                ));
            }
        }
        Err(error) => failures.push(format!(
            "unknown id 21 (explicit): gave {error:?}, expected Decode(Syntax(_))"
        )),
    }
    if is_wire_mode() {
        failures.push("unknown id 21 (explicit): wire mode still true after error".to_string());
    }

    assert!(
        failures.is_empty(),
        "struct-specific malformed-wire failures:\n{}",
        failures.join("\n")
    );
    assert!(!is_wire_mode());
}
