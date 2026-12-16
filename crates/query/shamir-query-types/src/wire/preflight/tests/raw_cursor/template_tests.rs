//! Hand-built byte-literal coverage for the INSERT template walker
//! (`walk_template_storage_value`): a valid EXT+1 executable template for
//! every top-level executable `FilterValue` tag (8, 9, 10, 11, 12 — §9
//! admits 8..=12 only) and one refusal
//! per strict grammar rule — `{0: ...}` payload wrappers on tags 9–11, the
//! numeric `FnCall` discriminant, required members on RefStep / FnCall /
//! FilterExpr / Cond, single nonzero field id nav steps (scalar only — the
//! old IdPath-array step form is refused), EXT type byte and trailing-byte
//! checks, the §9 top-level executable-tag closure (8..=12 only — the
//! reactive tag 16 is refused as a top-level EXT+1 tag, but is legal inside
//! a nested `FilterValue` grammar context, covered against the production
//! numeric `walk_filter_value` entry point), and the shared
//! `MAX_RAW_WIRE_DEPTH` physical-depth ledger. Every case calls the
//! production API directly and asserts the exact result.

use crate::wire::preflight::raw_cursor::{
    walk_filter_value, walk_template_storage_value, RawCursor, RawCursorError,
};

/// Field id 17 as a canonical bin8 storage key (`K(F)`).
const KEY17: &[u8] = &[0xc4, 0x01, 0x11];

/// Wrap one MessagePack value as a one-record template body whose sole
/// field (id 17) carries `value` as an EXT+1 executable operand.
fn template(value: &[u8]) -> Vec<u8> {
    let mut body = vec![0x81];
    body.extend_from_slice(KEY17);
    body.push(0xc7);
    body.push(u8::try_from(value.len()).expect("operand fits ext8"));
    body.push(0x01); // EXT type +1 (executable operand)
    body.extend_from_slice(value);
    body
}

#[test]
fn tag8_query_ref_template_is_accepted() {
    // $query: {8: {0: op slot 0, 1: [{0: field id 17}]}} — a reference
    // navigation step is ONE nonzero scalar field id, both members present.
    let value = &[0x81, 0x08, 0x82, 0x00, 0x00, 0x01, 0x91, 0x81, 0x00, 0x11];
    assert_eq!(walk_template_storage_value(&template(value)), Ok(()));
}

#[test]
fn nav_step_rejects_id_path_array_form() {
    // The old array step form {0: [17]} is refused: a reference navigation
    // step names ONE nonzero scalar field id, never an IdPath array.
    let value = &[
        0x81, 0x08, 0x82, 0x00, 0x00, 0x01, 0x91, 0x81, 0x00, 0x91, 0x11,
    ];
    assert_eq!(
        walk_template_storage_value(&template(value)),
        Err(RawCursorError::Malformed)
    );
}

#[test]
fn tag9_fn_call_simple_template_is_accepted() {
    // $fn: {9: {0: {0: "NOW"}}} — {0: ...} wrapper, discriminant 0 (simple).
    let value = &[0x81, 0x09, 0x81, 0x00, 0x81, 0x00, 0xa3, b'N', b'O', b'W'];
    assert_eq!(walk_template_storage_value(&template(value)), Ok(()));
}

#[test]
fn tag10_filter_expr_template_is_accepted() {
    // $expr: {10: {0: {0: op 0, 1: [{2: 1}]}}} — wrapper + both members.
    let value = &[
        0x81, 0x0a, 0x81, 0x00, 0x82, 0x00, 0x00, 0x01, 0x91, 0x81, 0x02, 0x01,
    ];
    assert_eq!(walk_template_storage_value(&template(value)), Ok(()));
}

#[test]
fn tag11_cond_template_is_accepted() {
    // $cond: {11: {0: {0: is-null([17]), 1: "yes", 2: null}}} — wrapper and
    // all three Cond members.
    let value = &[
        0x81, 0x0b, 0x81, 0x00, 0x83, 0x00, 0x81, 0x09, 0x81, 0x00, 0x91, 0x11, 0x01, 0x81, 0x05,
        0xa3, b'y', b'e', b's', 0x02, 0x00,
    ];
    assert_eq!(walk_template_storage_value(&template(value)), Ok(()));
}

#[test]
fn tag12_param_template_is_accepted() {
    // $param: {12: {0: slot 1}} — exact one-entry payload map.
    let value = &[0x81, 0x0c, 0x81, 0x00, 0x01];
    assert_eq!(walk_template_storage_value(&template(value)), Ok(()));
}

#[test]
fn tag16_top_level_reactive_operand_is_refused() {
    // §9: EXT+1 top-level executable operands admit tags 8..=12 ONLY; the
    // reactive tag 16 is refused before mutation (the production walker and
    // the typed template validator agree), so no valid top-level tag-16
    // template exists on this wire.
    let value = &[0x81, 0x10, 0x81, 0x00, 0x00];
    assert_eq!(
        walk_template_storage_value(&template(value)),
        Err(RawCursorError::Malformed)
    );
}

#[test]
fn tag16_reactive_nested_filter_value_is_accepted() {
    // The reactive tag 16 is a legal FilterValue in a nested grammar
    // context: {6: [{16: {0: event 0}}]} — a tag-6 array element wrapping
    // the reactive payload (event selector index 0..=3) — walked through
    // the production numeric entry point, consuming the whole body.
    let body = &[0x81, 0x06, 0x91, 0x81, 0x10, 0x81, 0x00, 0x00];
    let mut cursor = RawCursor::new(body);
    assert_eq!(walk_filter_value(&mut cursor, 0), Ok(()));
    assert_eq!(cursor.position(), body.len());
}

#[test]
fn tag16_nested_filter_value_rejects_event_selector_out_of_range() {
    // The reactive payload {0: event} admits selector indexes 0..=3 only;
    // the same nested shape with selector 4 is refused.
    let body = &[0x81, 0x06, 0x91, 0x81, 0x10, 0x81, 0x00, 0x04];
    let mut cursor = RawCursor::new(body);
    assert_eq!(
        walk_filter_value(&mut cursor, 0),
        Err(RawCursorError::Malformed)
    );
}

#[test]
fn nested_filter_value_rejects_nesting_past_max_raw_wire_depth() {
    // Physical depth ledger at the raw `FilterValue` root: a value built as
    // N nested {6: [...]} element-wise FilterValues ending in the reactive
    // leaf {16: {0: 0}} occupies 2N container levels for the tag-6
    // envelopes/arrays plus 2 for the tag-16 envelope and its payload map.
    // At N = 127 that is exactly MAX_RAW_WIRE_DEPTH (= 256): accepted with
    // the whole body consumed; at N = 128 the walk must fail with
    // DepthExceeded. No EXT envelope is involved.
    let deep = |wrappers: usize| -> Vec<u8> {
        let mut body = Vec::new();
        for _ in 0..wrappers {
            body.extend_from_slice(&[0x81, 0x06, 0x91]); // {6: [ ... ]}
        }
        // innermost leaf: the allowed nested reactive value {16: {0: 0}}
        body.extend_from_slice(&[0x81, 0x10, 0x81, 0x00, 0x00]);
        body
    };
    // 127 wrappers x 2 levels + tag-16 envelope + payload map = 256.
    let mut cursor = RawCursor::new(&deep(127));
    assert_eq!(walk_filter_value(&mut cursor, 0), Ok(()));
    assert_eq!(cursor.position(), deep(127).len());
    // 128 wrappers push the leaf payload map past the bound: DepthExceeded.
    let mut cursor = RawCursor::new(&deep(128));
    assert_eq!(
        walk_filter_value(&mut cursor, 0),
        Err(RawCursorError::DepthExceeded)
    );
}

#[test]
fn ref_step_requires_both_members() {
    // {8: {0: op slot}} only — the steps member is required.
    let value = &[0x81, 0x08, 0x81, 0x00, 0x00];
    assert_eq!(
        walk_template_storage_value(&template(value)),
        Err(RawCursorError::Malformed)
    );
}

#[test]
fn ref_step_requires_op_slot_member() {
    // {8: {1: []}} only — the op-slot member 0 is required alongside steps.
    let value = &[0x81, 0x08, 0x81, 0x01, 0x90];
    assert_eq!(
        walk_template_storage_value(&template(value)),
        Err(RawCursorError::Malformed)
    );
}

#[test]
fn fn_call_rejects_malformed_payload_wrapper() {
    // Tag 9 payload must be the one-entry {0: ...} wrapper, not a two-entry
    // map.
    let value = &[0x81, 0x09, 0x82, 0x00, 0x00, 0xa3, b'N', b'O', b'W'];
    assert_eq!(
        walk_template_storage_value(&template(value)),
        Err(RawCursorError::Malformed)
    );
}

#[test]
fn fn_call_rejects_unknown_discriminant() {
    // The FnCall discriminant map admits only keys 0 (simple) and 1
    // (complex); 5 is refused.
    let value = &[0x81, 0x09, 0x81, 0x00, 0x81, 0x05, 0xa3, b'N', b'O', b'W'];
    assert_eq!(
        walk_template_storage_value(&template(value)),
        Err(RawCursorError::Malformed)
    );
}

#[test]
fn filter_expr_rejects_malformed_payload_wrapper() {
    // Tag 10 payload must be the one-entry {0: ...} wrapper, not a two-entry
    // map (this wrapper check lives in walk_filter_expr, distinct from the
    // tag 9 and tag 11 checks).
    let value = &[0x81, 0x0a, 0x82, 0x00, 0x00, 0x01, 0x90];
    assert_eq!(
        walk_template_storage_value(&template(value)),
        Err(RawCursorError::Malformed)
    );
}

#[test]
fn cond_rejects_malformed_payload_wrapper() {
    // Tag 11 payload must be the one-entry {0: ...} wrapper, not a two-entry
    // map (this wrapper check lives in walk_cond).
    let value = &[0x81, 0x0b, 0x82, 0x00, 0x00, 0x02, 0x00];
    assert_eq!(
        walk_template_storage_value(&template(value)),
        Err(RawCursorError::Malformed)
    );
}

#[test]
fn fn_call_complex_requires_name_member() {
    // Discriminant 1 (complex) with only the args member — name is required.
    let value = &[0x81, 0x09, 0x81, 0x00, 0x81, 0x01, 0x81, 0x01, 0x90];
    assert_eq!(
        walk_template_storage_value(&template(value)),
        Err(RawCursorError::Malformed)
    );
}

#[test]
fn filter_expr_requires_args_member() {
    // Wrapper {0: {0: op index}} only — args member 1 is required.
    let value = &[0x81, 0x0a, 0x81, 0x00, 0x81, 0x00, 0x00];
    assert_eq!(
        walk_template_storage_value(&template(value)),
        Err(RawCursorError::Malformed)
    );
}

#[test]
fn cond_requires_else_member() {
    // Wrapper {0: {0: filter, 1: then}} only — else member 2 is required.
    let value = &[
        0x81, 0x0b, 0x81, 0x00, 0x82, 0x00, 0x81, 0x09, 0x81, 0x00, 0x91, 0x11, 0x01, 0x81, 0x05,
        0xa3, b'y', b'e', b's',
    ];
    assert_eq!(
        walk_template_storage_value(&template(value)),
        Err(RawCursorError::Malformed)
    );
}

#[test]
fn nav_step_rejects_zero_field_id() {
    // A reference field navigation step is ONE nonzero field id; {0: 0} is
    // refused.
    let value = &[0x81, 0x08, 0x82, 0x00, 0x00, 0x01, 0x91, 0x81, 0x00, 0x00];
    assert_eq!(
        walk_template_storage_value(&template(value)),
        Err(RawCursorError::Malformed)
    );
}

#[test]
fn ext_operand_rejects_wrong_type_byte() {
    // EXT type +2 is not an executable operand (only +1 is admitted).
    let mut body = vec![0x81];
    body.extend_from_slice(KEY17);
    body.extend_from_slice(&[0xc7, 0x05, 0x02, 0x81, 0x0c, 0x81, 0x00, 0x01]);
    assert_eq!(
        walk_template_storage_value(&body),
        Err(RawCursorError::Malformed)
    );
}

#[test]
fn ext_operand_rejects_trailing_payload_bytes() {
    // Six declared payload bytes around a five-byte operand — the trailing
    // byte is refused before any staging.
    let mut body = vec![0x81];
    body.extend_from_slice(KEY17);
    body.extend_from_slice(&[0xc7, 0x06, 0x01, 0x81, 0x0c, 0x81, 0x00, 0x01, 0x00]);
    assert_eq!(
        walk_template_storage_value(&body),
        Err(RawCursorError::Malformed)
    );
}

#[test]
fn ext_operand_rejects_non_executable_top_level_tag() {
    // Literal-key tag 13 is not an executable operand tag (8..=12 only);
    // the declared ext8 length covers exactly the three payload bytes.
    let mut body = vec![0x81];
    body.extend_from_slice(KEY17);
    body.extend_from_slice(&[0xc7, 0x03, 0x01, 0x81, 0x0d, 0x11]);
    assert_eq!(
        walk_template_storage_value(&body),
        Err(RawCursorError::Malformed)
    );
}
