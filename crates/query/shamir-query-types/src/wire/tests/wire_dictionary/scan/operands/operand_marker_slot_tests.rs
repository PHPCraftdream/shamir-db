//! Behavioral proofs for the operand-slot classification at the REAL serde
//! DTO boundary: the IDENTICAL marker-shaped map (a `QueryValue` map literal
//! on the wire, the shape a `FilterValue` grammar slot also receives) is
//! DATA when decoded through a Literal-classified DTO and GRAMMAR when
//! decoded through an Executable-classified DTO. Both decodes go through the
//! ACTUAL DTO `Deserialize` paths — `InsertedRecord` (whose `fields` member
//! is a `QueryValue`) and `ConstraintsDto` (whose `default` member is an
//! `Option<FilterValue>`, decoded by the existing hand-written `FilterValue`
//! decoder) — NOT through standalone `QueryValue` decodes feeding only the
//! generic `FilterValue` helper. These are serde DTO boundary tests, the
//! documented exception to the query-builder rule.

use serde_json::json;
use shamir_types::types::value::QueryValue;

use super::operand_registry::{operand_registry, SlotClass};
use crate::admin::ConstraintsDto;
use crate::filter::FilterValue;
use crate::ops::write::InsertedRecord;

/// The IDENTICAL marker `serde_json::Value` decoded through BOTH real DTO
/// paths: once through a Literal-classified edge (`InsertedRecord.fields`)
/// and once through an Executable-classified edge (`ConstraintsDto.default`)
/// — one shared `Value`, cloned for the first decode, so both DTO decodes
/// provably start from the same marker.
///
/// LITERAL SLOT: decoded through the real `InsertedRecord` DTO
/// `Deserialize` path the marker is preserved unchanged as an ordinary
/// `QueryValue::Map` — the marker key stays data, and nothing converts it
/// into filter grammar.
///
/// EXECUTABLE SLOT: the same marker arriving at `ConstraintsDto.default`,
/// decoded through the real `ConstraintsDto` DTO `Deserialize` path, is
/// routed into the existing hand-written `FilterValue` decoder, which
/// returns its grammar variant (`FilterValue::Param`) — the marker becomes
/// grammar, not data.
///
/// NOTE (public type-contract mismatch, precise phrasing for the
/// runtime-registry round): the SDK write ComputedExpr PUBLIC TS TYPE
/// (`crates/client/shamir-client-ts/src/core/types/write/write.ts:59`)
/// admits SIX expression forms, including the standalone `$ref` object; the
/// engine's `RESERVED_MARKER_KEYS`
/// (`crates/engine/shamir-engine/src/query/batch/runner/param_subst.rs:88`)
/// recognizes only FIVE marker keys, and the SDK runtime marker registries
/// (`qvHasOperandMarker` / `OPERAND_MARKERS`,
/// `crates/client/shamir-client-ts/src/core/support/interner-ops.ts:220`)
/// also list only five. This is a PUBLIC TYPE-CONTRACT MISMATCH — the type
/// advertises a standalone `$ref` form that BOTH runtime marker registries
/// omit — NOT a six-versus-five SDK-diversion mismatch, and NOT a broken
/// runtime `FnCall+$ref` behavior: the `$fn`-with-nested-`$ref` composite
/// is handled separately by the table layer
/// (`write_helpers::resolve_computed_record`). Resolving the type-vs-registry
/// gap stays for the runtime-registry round.
#[test]
fn literal_and_executable_slots_decode_same_marker_through_real_dtos() {
    assert_eq!(
        operand_registry().get("InsertedRecord.fields"),
        Some(&SlotClass::Literal),
        "registry must classify the returned-record-fields edge as a literal slot"
    );
    assert_eq!(
        operand_registry().get("ConstraintsDto.default"),
        Some(&SlotClass::Executable),
        "registry must classify the constraint-default edge as an executable slot"
    );
    let marker = json!({
        "$param": "p1",
    });
    // LITERAL SLOT decode: from a CLONE of the shared marker `Value`.
    let record: InsertedRecord = serde_json::from_value(marker.clone())
        .expect("marker-shaped map must decode through the InsertedRecord DTO");
    assert!(
        record.id.is_none(),
        "no `_id` was sent: the DTO id member must stay unset"
    );
    match &record.fields {
        QueryValue::Map(map) => {
            assert_eq!(
                map.get("$param"),
                Some(&QueryValue::Str("p1".to_owned())),
                "the marker key and its value must survive as ordinary map data"
            );
        }
        other => panic!("expected the marker map preserved as QueryValue::Map, got {other:?}"),
    }
    // EXECUTABLE SLOT decode: from the SAME marker `Value`.
    let dto: ConstraintsDto = serde_json::from_value(json!({
        "default": marker,
    }))
    .expect("marker-shaped map must decode through the ConstraintsDto DTO");
    // DTO field state: only `default` was sent; every other member stays at
    // its serde default.
    assert!(
        dto.required.is_none(),
        "unset constraint members must stay None"
    );
    assert!(
        dto.one_of.is_none(),
        "unset constraint members must stay None"
    );
    match dto.default {
        Some(FilterValue::Param { name }) => assert_eq!(name, "p1"),
        other => panic!(
            "$param map must decode through ConstraintsDto as FilterValue::Param, got {other:?}"
        ),
    }
}
