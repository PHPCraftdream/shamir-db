//! Strict signed-marker provenance for nested results and output slots.
//!
//! Design oracle: `docs/dev-artifacts/design/field-id-wire.md` §A (`U` = no
//! signed marker for an identifier, even when the payload is nonnegative),
//! §12 (schema receipt `{18:{0:opTag,1:payload}}`), §14 (`QueryResult.value`
//! sub-batch = `{childO:QueryResult}`).
//!
//! Root cause covered: `RawQueryResultValueVisitor` used to keep
//! signed-positive value-position integers as rmpv positive integers, and
//! `QueryResultValue::resolve` re-encodes canonically with `write_uint`,
//! silently laundering the signed marker to unsigned before the strict
//! receipt decoders (`UnsignedU8`) run. The raw visitor now refuses
//! nonnegative signed markers at the point of observation; negative scalars
//! and the original-bytes CALL `DVal` path stay intact.
//!
//! All bytes below are exact MessagePack wire shapes of production DTOs;
//! every assertion goes through `wire_decode` / `resolve_value` — no forged
//! helpers.

use crate::read::core::field_path::{FieldTarget, OpSlot, OutputSlot};
use crate::read::core::results::query_result::{QueryResultValue, QueryResultValueKind};
use crate::read::receipts::{SchemaReceiptDto, TypedReplyDto};
use crate::read::{QueryRecord, QueryResult};
use crate::wire::codec::wire_decode;

/// Parent `QueryResult` wire map `{1: [], 4: value}` (member 1 `records` is
/// required and empty); the value is the sub-batch
/// map `{1: child}`; the child is `{1: [ {18:{0:opTag,1:payload}} ]}` and
/// the payload is mutation `{3: schemaVersion=1}`.
///
/// `op_tag_bytes` is the record-18 schema-receipt op tag 53 (`0x35`): either
/// the legal unsigned fixint or the noncanonical signed `d0 35`.
fn sub_batch_parent_bytes(op_tag_bytes: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::new();
    // parent: map(2), member 1 = records (required, empty array), member 4 = value
    bytes.extend_from_slice(&[0x82, 0x01, 0x90, 0x04]);
    // value: map(1), key 1 = child
    bytes.extend_from_slice(&[0x81, 0x01]);
    // child: map(1), member 1 = records
    bytes.extend_from_slice(&[0x81, 0x01]);
    // records: array(1)
    bytes.push(0x91);
    // record 18: map(1) {18: body}
    bytes.extend_from_slice(&[0x81, 0x12]);
    // body: map(2) {0: opTag, 1: payload}
    bytes.extend_from_slice(&[0x82, 0x00]);
    bytes.extend_from_slice(op_tag_bytes);
    bytes.extend_from_slice(&[0x01]);
    // mutation payload: map(1) {3: 1}
    bytes.extend_from_slice(&[0x81, 0x03, 0x01]);
    bytes
}

/// Nonnegative value carrying a SIGNED marker (`d0 35`) inside the nested
/// schema-receipt op-tag position must be refused at raw decode, not
/// laundered to unsigned by canonical re-encoding during resolution.
#[test]
fn signed_child_schema_receipt_op_tag_refused() {
    let bytes = sub_batch_parent_bytes(&[0xd0, 0x35]);
    let error = wire_decode::<QueryResult>(&bytes)
        .expect_err("signed schema-receipt op tag must be refused");
    assert!(
        error
            .to_string()
            .contains("typed receipt identifiers must use unsigned MessagePack integer markers"),
        "unexpected error: {error}"
    );
}

/// The same bytes with the unsigned op tag (`35` fixint) decode and resolve
/// to `SubBatch` under child slot 1, with the typed schema receipt intact.
#[test]
fn unsigned_child_schema_receipt_resolves_sub_batch_slot_1() {
    let bytes = sub_batch_parent_bytes(&[0x35]);
    let mut result = wire_decode::<QueryResult>(&bytes).expect("unsigned op tag must decode");
    result
        .resolve_value(QueryResultValueKind::SubBatch)
        .expect("sub-batch resolution must succeed");
    let value = result.value.as_ref().expect("value must be present");
    let QueryResultValue::SubBatch(children) = value else {
        panic!("expected SubBatch, got {value:?}");
    };
    assert_eq!(children.len(), 1, "exactly one child slot");
    let child = children.get(&OpSlot(1)).expect("child slot 1 must resolve");
    let records = &child.records;
    assert_eq!(records.len(), 1, "child must carry one record");
    let QueryRecord::TypedReply(TypedReplyDto::SchemaReceipt(SchemaReceiptDto::Mutation {
        operation_tag,
        receipt,
    })) = &records[0]
    else {
        panic!("expected typed schema receipt, got {:?}", records[0]);
    };
    assert_eq!(*operation_tag, 53, "mutation op tag 53 (SET)");
    assert_eq!(receipt.schema_version, 1, "payload schema version");
}

/// `FieldTarget` output-slot member (`{0:Cₒ}`) must reject a signed marker
/// even for a nonnegative payload (`d0 02`), per §A; unsigned resolves.
#[test]
fn field_target_output_slot_rejects_signed_marker() {
    let signed = [0x81, 0x00, 0xd0, 0x02];
    wire_decode::<FieldTarget>(&signed).expect_err("signed output-slot marker must be refused");
    let unsigned = [0x81, 0x00, 0x02];
    let target = wire_decode::<FieldTarget>(&unsigned).expect("unsigned output slot must decode");
    assert_eq!(target, FieldTarget::Output(OutputSlot(2)));
}

/// Legal signed NEGATIVE scalar data in the raw unresolved value position is
/// still accepted (design §A: existing scalar-value rules do not change).
#[test]
fn negative_scalar_value_still_decodes() {
    // parent {1: [], 4: i16(-5)} → `82 01 90 04 d1 ff fb`
    let bytes = [0x82, 0x01, 0x90, 0x04, 0xd1, 0xff, 0xfb];
    let result = wire_decode::<QueryResult>(&bytes).expect("negative scalar is legal");
    let QueryResultValue::Unresolved(value) = result.value.as_ref().expect("value present") else {
        panic!("expected unresolved value, got {:?}", result.value);
    };
    assert_eq!(
        value.as_i64(),
        Some(-5),
        "negative scalar must be preserved"
    );
}

/// A signed-POSITIVE scalar in a GENERIC value position stays legal raw
/// `Int` data — the strictness is contextual, never blanket.
#[test]
fn generic_signed_positive_scalar_still_decodes() {
    // parent {1: [], 4: i8(+5)} → `82 01 90 04 d0 05`
    let bytes = [0x82, 0x01, 0x90, 0x04, 0xd0, 0x05];
    let result =
        wire_decode::<QueryResult>(&bytes).expect("generic signed-positive scalar is legal");
    let QueryResultValue::Unresolved(value) = result.value.as_ref().expect("value present") else {
        panic!("expected unresolved value, got {:?}", result.value);
    };
    assert_eq!(value.as_i64(), Some(5), "scalar value must be preserved");
}

/// Context must not leak through containers: sub-batch slot 18 maps to a
/// whole child `QueryResult` whose member 0 is a `TransactionInfo` MAP (not
/// the schema op tag), so its signed-positive `tx_id` scalar stays legal and
/// the child resolves under slot 18. Wire shape:
/// parent `{1: [], 4:{18: child}}`, child `{0: receipt, 1: records}`;
/// committed receipt `{0: i8(99) tx_id, 1: 0 committed, 8: 0 visible}` —
/// the v3 `TransactionInfo` contract (numeric ids: tx_id 0, status 1,
/// visibility 8; `VisibilityState::Visible` wire byte `0x00`) requires an
/// explicit `visibility` member for committed outcomes, and `records`
/// (member 1) is a required `QueryResult` member.
#[test]
fn sub_batch_slot_18_child_receipt_map_is_not_typed_scalar() {
    // parent {1: [], 4: value}; value {18: child}; child {0: receipt, 1: []};
    // receipt {0: d0 63, 1: 0 committed, 8: 0x00 visible}
    let bytes = vec![
        // parent: map(2) {1: [] records, 4: value}
        0x82, 0x01, 0x90, 0x04, // value: map(1) {18: child}
        0x81, 0x12, // child: map(2) {0: receipt, 1: records}
        0x82, 0x00, // receipt: map(3) {0: tx_id, 1: status, 8: visibility}
        0x83, 0x00, 0xd0, 0x63, 0x01, 0x00, 0x08,
        0x00, // child member 1: records (required, empty)
        0x01, 0x90,
    ];
    let mut result =
        wire_decode::<QueryResult>(&bytes).expect("container context must not arm strictness");
    result
        .resolve_value(QueryResultValueKind::SubBatch)
        .expect("sub-batch resolution must succeed");
    let QueryResultValue::SubBatch(children) = result.value.as_ref().expect("value present") else {
        panic!("expected SubBatch, got {:?}", result.value);
    };
    let child = children.get(&OpSlot(18)).expect("child slot 18");
    assert!(child.receipt.is_some(), "child receipt must decode");
    assert_eq!(child.receipt.as_ref().map(|info| info.tx_id), Some(99));
    assert_eq!(
        child
            .receipt
            .as_ref()
            .map(|info| matches!(info.status, crate::ops::batch::TransactionStatus::Committed)),
        Some(true),
        "committed status must decode"
    );
}

/// Parent `QueryResult` `{1: [], 4: {1: child}}`; child `{1: records}`;
/// records carry record 18 with a SchemaReceipt GET body
/// `{0: 55, 1: SchemaGetPayload}` where the payload is
/// `{0: table, 1: repo, 2: schema, 3: schema_version}`, `schema` is
/// `Vec<FieldRuleDto>` and each `FieldRuleWire` record is
/// `{0: path (IdPath array), 1: type}`. `field_id_bytes` is the single
/// `FieldId` segment: either the unsigned fixint `05` or the noncanonical
/// signed `d0 05`.
fn get_receipt_parent_bytes(field_id_bytes: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::new();
    // parent: map(2) {1: records=[], 4: value}
    bytes.extend_from_slice(&[0x82, 0x01, 0x90, 0x04]);
    // value: map(1) {1: child}
    bytes.extend_from_slice(&[0x81, 0x01]);
    // child: map(1) {1: records}
    bytes.extend_from_slice(&[0x81, 0x01]);
    // records: array(1)
    bytes.push(0x91);
    // record 18: map(1) {18: body}
    bytes.extend_from_slice(&[0x81, 0x12]);
    // body: map(2) {0: 55, 1: payload}
    bytes.extend_from_slice(&[0x82, 0x00, 0x37, 0x01]);
    // payload: map(4) {0: "t", 1: "r", 2: schema, 3: 1}
    bytes.extend_from_slice(&[0x84, 0x00, 0xa1, b't', 0x01, 0xa1, b'r']);
    // schema: array(1); rule record: map(2) {0: path, 1: type}
    bytes.extend_from_slice(&[0x02, 0x91, 0x82, 0x00]);
    // path: array(1) of FieldId
    bytes.push(0x91);
    bytes.extend_from_slice(field_id_bytes);
    // rule type: "s"; payload schema_version: 1
    bytes.extend_from_slice(&[0x01, 0xa1, b's', 0x03, 0x01]);
    bytes
}

/// A signed-positive `FieldId` segment inside the nested GET-receipt rule
/// path (`{...18:{0:55,1:{2:[{0:[d0 05]}}]}}`) must be refused at raw
/// `QueryResult` decode — not laundered to unsigned by the canonical
/// re-encode in `QueryResultValue::resolve`.
#[test]
fn signed_get_receipt_field_path_segment_refused() {
    let bytes = get_receipt_parent_bytes(&[0xd0, 0x05]);
    let error = wire_decode::<QueryResult>(&bytes)
        .expect_err("signed GET-receipt path segment must be refused");
    assert!(
        error
            .to_string()
            .contains("typed receipt identifiers must use unsigned MessagePack integer markers"),
        "unexpected error: {error}"
    );
}

/// The signed-only mutation oracle of the previous test, with the canonical
/// unsigned segment, decodes and resolves to `SubBatch` under slot 1 with
/// the typed `SchemaReceiptDto::Get` intact (path segment 5, type "s",
/// schema_version 1).
#[test]
fn unsigned_get_receipt_field_path_resolves_sub_batch_slot_1() {
    let bytes = get_receipt_parent_bytes(&[0x05]);
    let mut result = wire_decode::<QueryResult>(&bytes).expect("unsigned path must decode");
    result
        .resolve_value(QueryResultValueKind::SubBatch)
        .expect("sub-batch resolution must succeed");
    let QueryResultValue::SubBatch(children) = result.value.as_ref().expect("value present") else {
        panic!("expected SubBatch, got {:?}", result.value);
    };
    let child = children.get(&OpSlot(1)).expect("child slot 1");
    let QueryRecord::TypedReply(TypedReplyDto::SchemaReceipt(SchemaReceiptDto::Get(receipt))) =
        &child.records[0]
    else {
        panic!(
            "expected typed schema GET receipt, got {:?}",
            child.records[0]
        );
    };
    assert_eq!(receipt.table, "t");
    assert_eq!(receipt.repo, "r");
    assert_eq!(receipt.schema_version, 1);
    assert_eq!(receipt.schema.len(), 1, "one field rule");
    assert_eq!(receipt.schema[0].path.segments().len(), 1, "one segment");
    assert_eq!(
        receipt.schema[0].path.segments()[0].get(),
        5,
        "path segment"
    );
    assert_eq!(receipt.schema[0].r#type, "s", "rule type");
}
