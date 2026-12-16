//! Complete wire-discriminator coverage for batch dispatch.

use serde_json::json;
use shamir_collections::TMap;

use crate::admin::shape_stats::{ListShapeStatsReq, ResetShapeStatsReq};
use crate::admin::{
    AddSchemaRuleOp, ConstraintsDto, FieldRuleDto, RemoveSchemaRuleOp, SetTableSchemaOp,
};
use crate::batch::{BatchLimits, BatchOp, BatchRequest, ForEachOp};
use crate::filter::{FieldId, FilterValue};
use crate::read::{BindingSlot, IdPath};
use crate::wire::codec::{wire_decode, wire_encode};

/// Kinds whose payloads retired the named wire channel: their round trip is
/// asserted on the numeric wire with typed ops instead of a raw named map.
/// The production `OpKind`/`op_kind` lookup surface was removed
/// (`batch/ops/op_kind.rs` deleted), so each surviving kind here gets a
/// DIRECT `BatchOp` fixture; the former enum-driven
/// `every_discriminator_decodes_and_round_trips_its_variant` test (and its
/// `fixture`/`variant_kind` helpers) existed solely to exercise that
/// removed surface and was deleted with it. Positive numeric-wire coverage
/// for the remaining payload kinds lives in the converted corpus under
/// `wire/codec/tests/derive/converted/`.

/// ForEach fixture: the nested `BatchRequest` carries a local-only `name`.
fn for_each_fixture() -> BatchOp {
    BatchOp::ForEach(ForEachOp {
        over: FilterValue::Array(vec![]),
        bind_row: BindingSlot(0),
        batch: BatchRequest {
            id: 1,
            name: None,
            transactional: false,
            isolation: None,
            visibility_wait: None,
            durability: None,
            index_visibility: None,
            queries: TMap::default(),
            return_all: true,
            return_only: None,
            limits: BatchLimits::default(),
            interner_epochs: TMap::default(),
            scopes: Vec::new(),
        },
    })
}

fn schema_rule_field() -> FieldRuleDto {
    FieldRuleDto {
        path: IdPath::new(vec![FieldId::new(1).unwrap()]).unwrap(),
        r#type: "string".into(),
        constraints: ConstraintsDto::default(),
        keyset_safe: false,
    }
}

fn add_schema_rule_fixture() -> BatchOp {
    BatchOp::AddSchemaRule(AddSchemaRuleOp {
        add_schema_rule: "users".into(),
        repo: "main".into(),
        rule: schema_rule_field(),
    })
}

fn set_table_schema_fixture() -> BatchOp {
    BatchOp::SetTableSchema(SetTableSchemaOp {
        set_table_schema: "users".into(),
        repo: "main".into(),
        schema: vec![schema_rule_field()],
        expected_version: None,
    })
}

fn remove_schema_rule_fixture() -> BatchOp {
    BatchOp::RemoveSchemaRule(RemoveSchemaRuleOp {
        remove_schema_rule: "users".into(),
        repo: "main".into(),
        path: IdPath::new(vec![FieldId::new(1).unwrap()]).unwrap(),
    })
}

/// The ForEach positive fixture above carries a nested [`BatchRequest`]
/// whose `name` is local-only (`skip_serializing` + `reject_wire_name` in
/// `batch_request.rs`): the numeric round-trip must succeed WITHOUT the
/// forbidden wire `name` key and decode back with `name == None`.
#[test]
fn for_each_numeric_batch_request_round_trips_without_local_only_name() {
    let op = for_each_fixture();
    let bytes = wire_encode(&op).expect("numeric encoding of ForEach must succeed");
    let decoded: BatchOp = wire_decode(&bytes).expect("numeric decoding of ForEach must succeed");
    let BatchOp::ForEach(loop_op) = decoded else {
        panic!("expected BatchOp::ForEach, got {decoded:?}");
    };
    assert_eq!(
        loop_op.batch.name, None,
        "local-only debug name must never travel the numeric wire"
    );
}

/// Malformed-wire cases: the raw map IS the subject under test, so these
/// inputs are hand-built raw numeric frames rather than builder output.
/// The BatchOp numeric decode is a one-entry external-enum map
/// `{tag: payload}` reached through `wire_decode`; the legacy named decode
/// refuses statically (batch_op.rs `named_form`), so the malformed cases
/// below all use numeric frames. Frozen declaration-order tags (design
/// §B/§11 pin 66 Batch / 67 ForEach / 68 Subscribe / 80 application_schema
/// / 89 cancel_tx): CancelTx 89, CancelCursorAdmin 90, ListShapeStats 91,
/// ResetShapeStats 92.
fn numeric_op_frame(tag: u8, payload: &[u8]) -> Vec<u8> {
    let mut bytes = vec![0x81, tag];
    bytes.extend_from_slice(payload);
    bytes
}

fn decode_numeric_frame(
    bytes: &[u8],
) -> Result<BatchOp, crate::wire::codec::StrictIdsError<rmp_serde::decode::Error>> {
    wire_decode(bytes)
}

/// Named-channel refusals for the schema DDL ops moved to the numeric
/// typed fixture above. The BatchOp named surface is removed statically
/// (batch_op.rs `named_form`, design Â§Â§3/Â§Â§14): BOTH named directions
/// refuse with the fixed BatchOp diagnostic BEFORE any payload serde runs,
/// so the typed payload guards (`FieldRuleDto` / `IdPath` refuse the named
/// channel in `admin/types/db/schema_ops.rs` / `read/core/field_path.rs`)
/// sit one level deeper and are pinned by their own unit tests. Here the
/// observable contract is the static BatchOp refusal, never silent
/// success.
#[test]
fn add_schema_rule_named_channel_is_refused() {
    let op = add_schema_rule_fixture();
    let error =
        rmp_serde::to_vec_named(&op).expect_err("named encoding of AddSchemaRule must be refused");
    assert!(
        error
            .to_string()
            .contains("BatchOp requires the numeric wire codec"),
        "unexpected error: {error}"
    );
    let error = rmp_serde::from_slice::<BatchOp>(
        &rmp_serde::to_vec_named(&json!({
            "add_schema_rule": "users",
            "repo": "main",
            "rule": { "path": [1], "type": "string" }
        }))
        .unwrap(),
    )
    .expect_err("named decoding of AddSchemaRule must be refused");
    assert!(
        error
            .to_string()
            .contains("BatchOp requires the numeric wire codec"),
        "unexpected error: {error}"
    );
}

#[test]
fn set_table_schema_named_channel_is_refused() {
    let op = set_table_schema_fixture();
    let error =
        rmp_serde::to_vec_named(&op).expect_err("named encoding of SetTableSchema must be refused");
    assert!(
        error
            .to_string()
            .contains("BatchOp requires the numeric wire codec"),
        "unexpected error: {error}"
    );
    let error = rmp_serde::from_slice::<BatchOp>(
        &rmp_serde::to_vec_named(&json!({
            "set_table_schema": "users",
            "repo": "main",
            "schema": [{ "path": [1], "type": "string" }]
        }))
        .unwrap(),
    )
    .expect_err("named decoding of SetTableSchema must be refused");
    assert!(
        error
            .to_string()
            .contains("BatchOp requires the numeric wire codec"),
        "unexpected error: {error}"
    );
}

#[test]
fn remove_schema_rule_named_channel_is_refused() {
    let op = remove_schema_rule_fixture();
    let error = rmp_serde::to_vec_named(&op)
        .expect_err("named encoding of RemoveSchemaRule must be refused");
    assert!(
        error
            .to_string()
            .contains("BatchOp requires the numeric wire codec"),
        "unexpected error: {error}"
    );
    let error = rmp_serde::from_slice::<BatchOp>(
        &rmp_serde::to_vec_named(&json!({
            "remove_schema_rule": "users",
            "repo": "main",
            "path": [1]
        }))
        .unwrap(),
    )
    .expect_err("named decoding of RemoveSchemaRule must be refused");
    assert!(
        error
            .to_string()
            .contains("BatchOp requires the numeric wire codec"),
        "unexpected error: {error}"
    );
}

#[test]
fn cancel_tx_duplicate_discriminator_is_rejected() {
    // Numeric frame {89: 5, 89: 6}: a second external-enum entry is
    // ambiguous, so the numeric BatchOp decode refuses it (the legacy named
    // channel refuses statically and cannot carry this stimulus).
    let wire = [0x82, 89, 5, 89, 6];
    assert!(
        decode_numeric_frame(&wire).is_err(),
        "duplicated cancel_tx discriminator must not decode"
    );
}

#[test]
fn list_shape_stats_duplicate_discriminator_is_rejected() {
    // Numeric frames: tag 91 (ListShapeStats), payload {0: "main"}.
    let payload = [0x81, 0x00, 0xa4, b'm', b'a', b'i', b'n'];
    let mut dup = vec![0x82, 91];
    dup.extend_from_slice(&payload);
    dup.push(91);
    dup.extend_from_slice(&payload);
    assert!(
        decode_numeric_frame(&dup).is_err(),
        "duplicated list_shape_stats discriminator must not decode"
    );
    // Control: the same frame with the repeat REMOVED decodes, so the
    // repeated discriminator is the only defect above.
    let control = numeric_op_frame(91, &payload);
    assert_eq!(
        decode_numeric_frame(&control).expect("control decodes"),
        BatchOp::ListShapeStats(ListShapeStatsReq {
            repo: "main".into(),
            limit: None,
        })
    );
}

#[test]
fn reset_shape_stats_duplicate_discriminator_is_rejected() {
    // Numeric frames: tag 92 (ResetShapeStats), payload {0: "main"}.
    let payload = [0x81, 0x00, 0xa4, b'm', b'a', b'i', b'n'];
    let mut dup = vec![0x82, 92];
    dup.extend_from_slice(&payload);
    dup.push(92);
    dup.extend_from_slice(&payload);
    assert!(
        decode_numeric_frame(&dup).is_err(),
        "duplicated reset_shape_stats discriminator must not decode"
    );
    // Control: the same frame with the repeat REMOVED decodes.
    let control = numeric_op_frame(92, &payload);
    assert_eq!(
        decode_numeric_frame(&control).expect("control decodes"),
        BatchOp::ResetShapeStats(ResetShapeStatsReq {
            repo: "main".into(),
        })
    );
}

#[test]
fn cancel_tx_missing_payload_is_rejected() {
    // Numeric frame {89: <absent>}: the declared entry has no payload, so
    // the truncated frame must refuse.
    let wire = [0x81, 89];
    assert!(decode_numeric_frame(&wire).is_err());
}

#[test]
fn cancel_tx_wrong_payload_type_is_rejected() {
    // Numeric frame {89: "x"}: a string handle must fail the u64 newtype.
    let wire = [0x81, 89, 0xa1, b'x'];
    assert!(decode_numeric_frame(&wire).is_err());
}

#[test]
fn cancel_tx_extra_field_is_rejected() {
    // Numeric frame {89: {0: 5}}: CancelTx takes a bare u64 payload, so a
    // map payload must refuse (no extra field is admissible).
    let wire = [0x81, 89, 0x81, 0x00, 5];
    assert!(decode_numeric_frame(&wire).is_err());
}

#[test]
fn cancel_cursor_admin_duplicate_discriminator_is_rejected() {
    // Numeric frames: tag 90 (CancelCursorAdmin), payload = bare cursor id.
    let wire = [0x82, 90, 7, 90, 8];
    assert!(decode_numeric_frame(&wire).is_err());
}

#[test]
fn cancel_cursor_admin_missing_payload_is_rejected() {
    // Numeric frame {90: <absent>}: truncated entry must refuse.
    let wire = [0x81, 90];
    assert!(decode_numeric_frame(&wire).is_err());
}

#[test]
fn cancel_cursor_admin_wrong_payload_type_is_rejected() {
    // Numeric frame {90: "x"}: a string id must fail the u64 newtype.
    let wire = [0x81, 90, 0xa1, b'x'];
    assert!(decode_numeric_frame(&wire).is_err());
}

#[test]
fn cancel_cursor_admin_extra_field_is_rejected() {
    // Numeric frame {90: {0: 5}}: a map payload must refuse.
    let wire = [0x81, 90, 0x81, 0x00, 5];
    assert!(decode_numeric_frame(&wire).is_err());
}
