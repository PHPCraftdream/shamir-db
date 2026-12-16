//! BatchOp numeric/named wire oracles, table driven from the snapshot `ops` array.

use crate::admin::{
    AddSchemaRuleOp, ConstraintsDto, CreateIndexOp, FieldRuleDto, RemoveSchemaRuleOp,
};
use crate::batch::{BatchOp, BatchRequest, ForEachOp, SubBatchOp};
use crate::filter::{Filter, FilterValue};
use crate::ops::write::types::{DeleteOp, SetOp, UpdateOp};
use crate::ops::write::{DVal, InsertOp};
use crate::read::{BindingSlot, FieldId, FieldTarget, IdPath, ReadQuery};
use crate::wire::codec::{is_wire_mode, wire_decode, wire_encode, StrictIdsError};
use crate::TableRef;
use serde::Deserialize;
use shamir_collections::TMap;
use std::path::PathBuf;

#[derive(Deserialize)]
struct Snapshot {
    types: serde_json::Value,
}

fn snapshot_ops() -> Vec<String> {
    let mut root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    root.pop();
    root.pop();
    root.pop();
    let bytes = std::fs::read(
        root.join("docs/guide-docs/client-server-protocol-spec/wire-dictionary.json"),
    )
    .expect("read checked-in wire snapshot");
    let snapshot: Snapshot = serde_json::from_slice(&bytes).expect("parse wire snapshot");
    snapshot
        .types
        .get("BatchOp")
        .expect("BatchOp snapshot")
        .get("ops")
        .expect("BatchOp ops array")
        .as_array()
        .expect("BatchOp ops array is a list")
        .iter()
        .map(|op| {
            op.get("variant")
                .and_then(serde_json::Value::as_str)
                .expect("variant string")
                .to_owned()
        })
        .collect()
}

const SAMPLE_JSON: &[(&str, &str)] = &[
    (
        "Read",
        r#"{"from":"x","select":{"items":[{"type":"all"}],"distinct":false}}"#,
    ),
    // Insert uses a typed sample below; named-form decode is intentionally refused.
    ("Insert", ""),
    ("Update", r#"{"update":"x","set":1}"#),
    ("Set", r#"{"set":"x","key":1,"value":1}"#),
    (
        "Delete",
        r#"{"delete_from":"x","where":{"op":"eq","field":["x"],"value":1}}"#,
    ),
    ("CreateDb", r#"{"create_db":"x"}"#),
    ("DropDb", r#"{"drop_db":"x"}"#),
    ("CreateRepo", r#"{"create_repo":"x"}"#),
    ("DropRepo", r#"{"drop_repo":"x"}"#),
    ("RenameRepo", r#"{"rename_repo":"x","to":"x"}"#),
    ("AlterRepo", r#"{"alter_repo":"x"}"#),
    ("RenameDb", r#"{"rename_db":"x","to":"x"}"#),
    ("CreateTable", r#"{"create_table":"x","repo":"main"}"#),
    ("DropTable", r#"{"drop_table":"x","repo":"main"}"#),
    (
        "RenameTable",
        r#"{"rename_table":"x","to":"x","repo":"main"}"#,
    ),
    (
        "CreateIndex",
        r#"{"create_index":"x","table":"x","fields":[],"unique":false,"sorted":false,"repo":"main"}"#,
    ),
    (
        "DropIndex",
        r#"{"drop_index":"x","table":"x","repo":"main"}"#,
    ),
    (
        "RenameIndex",
        r#"{"rename_index":"x","to":"x","table":"x","repo":"main"}"#,
    ),
    (
        "SetBufferConfig",
        r#"{"set_buffer_config":"x","repo":"main","config":{"max_bytes":1,"max_entries":1,"flush_interval_ms":1,"flush_batch_size":1}}"#,
    ),
    (
        "GetBufferConfig",
        r#"{"get_buffer_config":"x","repo":"main"}"#,
    ),
    (
        "AlterBufferConfig",
        r#"{"alter_buffer_config":"x","repo":"main","patch":{}}"#,
    ),
    ("List", r#"{"list":"databases"}"#),
    (
        "StartMigration",
        r#"{"start_migration":"x","repo":"main","dst_repo":"x","dst_engine":"x"}"#,
    ),
    ("CommitMigration", r#"{"commit_migration":"x"}"#),
    ("RollbackMigration", r#"{"rollback_migration":"x"}"#),
    ("MigrationStatus", r#"{"migration_status":"x"}"#),
    (
        "CreateUser",
        r#"{"create_user":"x","password":"x","roles":[]}"#,
    ),
    ("DropUser", r#"{"drop_user":"x"}"#),
    ("GrantRole", r#"{"grant_role":"x","user":"x"}"#),
    ("RevokeRole", r#"{"revoke_role":"x","user":"x"}"#),
    ("Chmod", r#"{"chmod":{"database":"x"},"mode":1}"#),
    ("Chown", r#"{"chown":{"database":"x"},"owner":1}"#),
    ("Chgrp", r#"{"chgrp":{"database":"x"},"group":null}"#),
    ("CreateGroup", r#"{"create_group":"x"}"#),
    ("DropGroup", r#"{"drop_group":{"id":1}}"#),
    ("RenameGroup", r#"{"rename_group":{"id":1},"to":"x"}"#),
    (
        "AddGroupMember",
        r#"{"add_group_member":{"id":1},"user":1}"#,
    ),
    (
        "RemoveGroupMember",
        r#"{"remove_group_member":{"id":1},"user":1}"#,
    ),
    ("AccessTree", r#"{"access_tree":true}"#),
    (
        "CreateFunction",
        r#"{"create_function":"x","replace":false}"#,
    ),
    ("DropFunction", r#"{"drop_function":"x"}"#),
    ("RenameFunction", r#"{"rename_function":"x","to":"x"}"#),
    ("DescribeFunction", r#"{"describe_function":"x"}"#),
    ("ExportFunction", r#"{"export_function":"x"}"#),
    ("CheckFunction", r#"{"check_function":{}}"#),
    ("AlterFunction", r#"{"alter_function":"x","optimize":"x"}"#),
    (
        "CreateValidator",
        r#"{"create_validator":"x","replace":false}"#,
    ),
    ("DropValidator", r#"{"drop_validator":"x"}"#),
    ("RenameValidator", r#"{"rename_validator":"x","to":"x"}"#),
    (
        "BindValidator",
        r#"{"bind_validator":"x","db":"x","repo":"main","table":"x","ops":[],"priority":1}"#,
    ),
    (
        "UnbindValidator",
        r#"{"unbind_validator":"x","db":"x","repo":"main","table":"x"}"#,
    ),
    (
        "ListValidators",
        r#"{"list_validators":"x","db":"x","repo":"main"}"#,
    ),
    (
        "SetTableSchema",
        r#"{"set_table_schema":"x","repo":"main","schema":[]}"#,
    ),
    (
        "AddSchemaRule",
        r#"{"add_schema_rule":"x","repo":"main","rule":{"path":[],"type":"string"}}"#,
    ),
    (
        "RemoveSchemaRule",
        r#"{"remove_schema_rule":"x","repo":"main","path":[]}"#,
    ),
    (
        "GetTableSchema",
        r#"{"get_table_schema":"x","repo":"main"}"#,
    ),
    ("DescribeTable", r#"{"describe_table":"x","repo":"main"}"#),
    ("DescribeRepo", r#"{"describe_repo":"x","repo":"main"}"#),
    ("CreateFunctionFolder", r#"{"create_function_folder":[]}"#),
    (
        "RenameFunctionFolder",
        r#"{"rename_function_folder":[],"to":[]}"#,
    ),
    ("InternerDump", r#"{"interner_dump":"main"}"#),
    ("InternerTouch", r#"{"interner_touch":"main","names":[]}"#),
    (
        "PurgeHistory",
        r#"{"purge_history":"x","repo":"main","scope":{"older_than":{"timestamp":1}}}"#,
    ),
    (
        "SetRetention",
        r#"{"set_retention":"x","repo":"main","retention":{}}"#,
    ),
    ("ChangesSince", r#"{"changes_since":1,"repo":"main"}"#),
    ("Call", r#"{"call":"x","repo":"main"}"#),
    (
        "Batch",
        r#"{"batch":{"id":1,"transactional":false,"queries":{"a":{"from":"users","select":{"items":[{"type":"all"}],"distinct":false},"return_result":true}},"return_all":true,"limits":{"max_queries":50,"max_dependency_depth":10,"max_execution_time_secs":30,"max_result_size":10485760,"max_nesting_depth":4,"max_iterations":1000,"max_total_queries":10000,"max_total_work":1000000,"max_page_size":100000,"max_offset":1000000},"result_encoding":"name"}}"#,
    ),
    (
        "ForEach",
        r#"{"over":1,"bind_row":0,"for_each":{"id":1,"transactional":false,"queries":{"a":{"from":"users","select":{"items":[{"type":"all"}],"distinct":false},"return_result":true}},"return_all":true,"limits":{"max_queries":50,"max_dependency_depth":10,"max_execution_time_secs":30,"max_result_size":10485760,"max_nesting_depth":4,"max_iterations":1000,"max_total_queries":10000,"max_total_work":1000000,"max_page_size":100000,"max_offset":1000000},"result_encoding":"name"}}"#,
    ),
    (
        "Subscribe",
        r#"{"subscribe":[],"deliver":"records","initial":false}"#,
    ),
    ("Unsubscribe", r#"{"unsubscribe":1}"#),
    (
        "CreateReplicationProfile",
        r#"{"create_replication_profile":"x","streams":[]}"#,
    ),
    (
        "DropReplicationProfile",
        r#"{"drop_replication_profile":"x"}"#,
    ),
    (
        "CreatePublication",
        r#"{"create_publication":"x","scopes":[]}"#,
    ),
    ("DropPublication", r#"{"drop_publication":"x"}"#),
    (
        "CreateSubscription",
        r#"{"create_subscription":"x","upstream":"x","publication":"x","profile":"x"}"#,
    ),
    ("DropSubscription", r#"{"drop_subscription":"x"}"#),
    (
        "AlterSubscription",
        r#"{"alter_subscription":"x","action":"pause"}"#,
    ),
    ("ListPublications", r#"{"list_publications":true}"#),
    ("ListSubscriptions", r#"{"list_subscriptions":true}"#),
    ("ReplicationStatus", r#"{"replication_status":true}"#),
    (
        "ApplicationSchema",
        r#"{"application_schema":true,"operation":"application_schema_status","payload":{"protocol_version":1,"target":{"database_identity":"8DfbjXLth7APvt3qQPgtf"}}}"#,
    ),
    ("StartBackup", r#"{"start_backup":true,"to":"x"}"#),
    ("BackupStatus", r#"{"backup_status":true}"#),
    ("CancelBackup", r#"{"cancel_backup":true}"#),
    (
        "ListActivity",
        r#"{"list_activity":true,"scope":"all","kind":"sessions","limit":1,"continuation":"x"}"#,
    ),
    (
        "StartExport",
        r#"{"start_export":true,"database":"x","schema_only":false,"include_artifacts":false}"#,
    ),
    ("ExportStatus", r#"{"export_status":true}"#),
    ("CancelExport", r#"{"cancel_export":true}"#),
    ("CancelRequest", r#"{"cancel_request":7}"#),
    ("CancelTx", r#"{"cancel_tx":7}"#),
    ("CancelCursorAdmin", r#"{"cancel_cursor_admin":7}"#),
    (
        "ListShapeStats",
        r#"{"list_shape_stats":true,"repo":"x","limit":1}"#,
    ),
    (
        "ResetShapeStats",
        r#"{"reset_shape_stats":true,"repo":"x"}"#,
    ),
];

/// Variants whose payload reaches a type this branch has not converted.
const BLOCKED: &[(&str, &str)] = &[
    ("Read", "SelectItem"),
    ("Update", "Filter"),
    ("Delete", "Filter"),
    ("CreateTable", "FieldRuleDto"),
    ("List", "ListOp"),
    ("CreateUser", "SecretString"),
    ("DropGroup", "GroupRef"),
    ("RenameGroup", "GroupRef"),
    ("AddGroupMember", "GroupRef"),
    ("RemoveGroupMember", "GroupRef"),
    ("SetTableSchema", "FieldRuleDto"),
    ("AddSchemaRule", "FieldRuleDto"),
    ("Call", "FilterValue"),
    // SubBatchOp.batch is a BatchRequest whose ReadQuery bodies always carry
    // a `Select` (Select::all default), so the nested sample reaches
    // `SelectItem`, not `FilterValue`.
    ("Batch", "SelectItem"),
    ("ForEach", "FilterValue"),
    ("Subscribe", "Filter"),
    ("ApplicationSchema", "SchemaMigrationAdminOp"),
    ("ListActivity", "ListActivityReq"),
    ("ListShapeStats", "ListShapeStatsReq"),
    ("ResetShapeStats", "ResetShapeStatsReq"),
];

/// Ratchet: a converted payload type must shrink this list.
const BLOCKED_COUNT: usize = 20;

fn blocked_type(variant: &str) -> Option<&'static str> {
    BLOCKED
        .iter()
        .find(|(name, _)| *name == variant)
        .map(|(_, pending)| *pending)
}

/// Nonempty source path [17] used by the converted typed samples.
fn path17() -> IdPath {
    IdPath::new(vec![FieldId::new(17).unwrap()]).unwrap()
}

/// Minimal current-typed BatchRequest: no name, no retired members.
fn sample_request() -> BatchRequest {
    BatchRequest {
        id: 1,
        name: None,
        transactional: false,
        isolation: None,
        durability: None,
        index_visibility: None,
        visibility_wait: None,
        queries: TMap::default(),
        return_all: true,
        return_only: None,
        limits: Default::default(),
        interner_epochs: TMap::default(),
        result_encoding: Default::default(),
    }
}

/// Typed construction for variants whose named JSON form is retired; the
/// sample list below keeps the untouched JSON-only variants.
fn typed_sample(variant: &str) -> Option<BatchOp> {
    Some(match variant {
        "Read" => BatchOp::Read(ReadQuery::new("x")),
        "Update" => BatchOp::Update(UpdateOp {
            update: TableRef::new("x"),
            where_clause: None,
            set: DVal::Int(1),
            select: None,
            expected_version: None,
        }),
        "Set" => BatchOp::Set(SetOp {
            set: TableRef::new("x"),
            key: DVal::Int(1),
            value: DVal::Int(1),
        }),
        "Delete" => BatchOp::Delete(DeleteOp {
            delete_from: TableRef::new("x"),
            where_clause: Filter::Eq {
                field: FieldTarget::Source(path17()),
                value: FilterValue::Int(1),
            },
            select: None,
            expected_version: None,
        }),
        "CreateIndex" => BatchOp::CreateIndex(CreateIndexOp {
            create_index: "x".into(),
            table: "x".into(),
            fields: vec![path17()],
            unique: false,
            sorted: false,
            repo: "main".into(),
            index_type: None,
            fts_tokenizer: None,
            fts_language: None,
            functional_op: None,
            functional_args: None,
            vector_dim: None,
            vector_metric: None,
            vector_quantization: None,
            include: Vec::new(),
            if_not_exists: false,
        }),
        "AddSchemaRule" => BatchOp::AddSchemaRule(AddSchemaRuleOp {
            add_schema_rule: "x".into(),
            repo: "main".into(),
            rule: FieldRuleDto {
                path: path17(),
                r#type: "string".into(),
                constraints: ConstraintsDto::default(),
                keyset_safe: false,
            },
        }),
        "RemoveSchemaRule" => BatchOp::RemoveSchemaRule(RemoveSchemaRuleOp {
            remove_schema_rule: "x".into(),
            repo: "main".into(),
            path: path17(),
        }),
        "Batch" => BatchOp::Batch(SubBatchOp {
            batch: sample_request(),
            bind: TMap::default(),
        }),
        "ForEach" => BatchOp::ForEach(ForEachOp {
            over: FilterValue::Int(1),
            bind_row: BindingSlot(0),
            batch: sample_request(),
        }),
        _ => return None,
    })
}

fn samples() -> Vec<(&'static str, BatchOp)> {
    let mut decoded = Vec::new();
    let mut failures = Vec::new();
    for (variant, json) in SAMPLE_JSON {
        if let Some(value) = typed_sample(variant) {
            decoded.push((*variant, value));
            continue;
        }
        if *variant == "Insert" {
            decoded.push((
                *variant,
                BatchOp::Insert(InsertOp {
                    insert_into: TableRef::new("x"),
                    records_idmsgpack: vec![],
                    select: None,
                    on_conflict: None,
                }),
            ));
            continue;
        }
        match serde_json::from_str::<BatchOp>(json) {
            Ok(value) => decoded.push((*variant, value)),
            Err(error) => failures.push(format!("{variant}: {error}")),
        }
    }
    assert!(
        failures.is_empty(),
        "samples that must decode on the named path:
{}",
        failures.join(
            "
"
        )
    );
    decoded
}

/// Exhaustive over `BatchOp`: a new variant must fail to compile here.
fn exhaustive(value: &BatchOp) {
    use BatchOp as B;
    match value {
        B::Read(_)
        | B::Insert(_)
        | B::Update(_)
        | B::Set(_)
        | B::Delete(_)
        | B::CreateDb(_)
        | B::DropDb(_)
        | B::CreateRepo(_)
        | B::DropRepo(_)
        | B::RenameRepo(_)
        | B::AlterRepo(_)
        | B::RenameDb(_)
        | B::CreateTable(_)
        | B::DropTable(_)
        | B::RenameTable(_)
        | B::CreateIndex(_)
        | B::DropIndex(_)
        | B::RenameIndex(_)
        | B::SetBufferConfig(_)
        | B::GetBufferConfig(_)
        | B::AlterBufferConfig(_)
        | B::List(_)
        | B::StartMigration(_)
        | B::CommitMigration(_)
        | B::RollbackMigration(_)
        | B::MigrationStatus(_)
        | B::CreateUser(_)
        | B::DropUser(_)
        | B::GrantRole(_)
        | B::RevokeRole(_)
        | B::Chmod(_)
        | B::Chown(_)
        | B::Chgrp(_)
        | B::CreateGroup(_)
        | B::DropGroup(_)
        | B::RenameGroup(_)
        | B::AddGroupMember(_)
        | B::RemoveGroupMember(_)
        | B::AccessTree(_)
        | B::CreateFunction(_)
        | B::DropFunction(_)
        | B::RenameFunction(_)
        | B::DescribeFunction(_)
        | B::ExportFunction(_)
        | B::CheckFunction(_)
        | B::AlterFunction(_)
        | B::CreateValidator(_)
        | B::DropValidator(_)
        | B::RenameValidator(_)
        | B::BindValidator(_)
        | B::UnbindValidator(_)
        | B::ListValidators(_)
        | B::SetTableSchema(_)
        | B::AddSchemaRule(_)
        | B::RemoveSchemaRule(_)
        | B::GetTableSchema(_)
        | B::DescribeTable(_)
        | B::DescribeRepo(_)
        | B::CreateFunctionFolder(_)
        | B::RenameFunctionFolder(_)
        | B::InternerDump(_)
        | B::InternerTouch(_)
        | B::PurgeHistory(_)
        | B::SetRetention(_)
        | B::ChangesSince(_)
        | B::Call(_)
        | B::Batch(_)
        | B::ForEach(_)
        | B::Subscribe(_)
        | B::Unsubscribe(_)
        | B::CreateReplicationProfile(_)
        | B::DropReplicationProfile(_)
        | B::CreatePublication(_)
        | B::DropPublication(_)
        | B::CreateSubscription(_)
        | B::DropSubscription(_)
        | B::AlterSubscription(_)
        | B::ListPublications(_)
        | B::ListSubscriptions(_)
        | B::ReplicationStatus(_)
        | B::ApplicationSchema(_)
        | B::StartBackup(_)
        | B::BackupStatus(_)
        | B::CancelBackup(_)
        | B::ListActivity(_)
        | B::StartExport(_)
        | B::ExportStatus(_)
        | B::CancelExport(_)
        | B::CancelRequest(_)
        | B::CancelTx(_)
        | B::CancelCursorAdmin(_)
        | B::ListShapeStats(_)
        | B::ResetShapeStats(_) => {}
    }
}

#[test]
fn batch_op_samples_cover_every_snapshot_variant_with_ids_and_bytes() {
    let ids = snapshot_ops();
    let cases = samples();
    assert_eq!(ids.len(), 93);
    assert_eq!(cases.len(), 93);
    assert_eq!(BLOCKED.len(), BLOCKED_COUNT);
    let mut cases = cases.iter();
    for (index, snapshot_variant) in ids.iter().enumerate() {
        let (variant, value) = cases.next().expect("sample for snapshot variant");
        assert_eq!(
            variant, snapshot_variant,
            "table order must follow the snapshot ops array"
        );
        exhaustive(value);
        let numeric = wire_encode(value).unwrap();
        assert_eq!(
            &numeric[..2],
            &[0x81, index as u8],
            "{variant}: numeric form must start with the map marker and declaration id"
        );
        let named = rmp_serde::to_vec_named(value);
        let named_only_refusal = matches!(
            *variant,
            "Read"
                | "Update"
                | "Set"
                | "Delete"
                | "CreateIndex"
                | "AddSchemaRule"
                | "RemoveSchemaRule"
                | "Batch"
                | "ForEach"
        );
        if named_only_refusal || *variant == "Insert" {
            // The dedicated refusal oracle below covers every retired variant
            // with hand-authored legacy named frames, so a serializer error
            // here can never silently drop coverage.
            if let Ok(bytes) = named {
                assert!(
                    wire_decode::<crate::batch::BatchOp>(&bytes).is_err(),
                    "{variant}: named payload unexpectedly decoded"
                );
            }
        } else {
            let named = named.expect("non-numeric-only BatchOp named form");
            assert_eq!(
                rmp_serde::from_slice::<crate::batch::BatchOp>(&named).unwrap(),
                *value
            );
        }
        match blocked_type(variant) {
            // Blocked variant: only the id prefix and the named bytes above are
            // asserted; its payload still reaches a pending type, so no numeric
            // roundtrip is claimed.
            // Insert is intentionally excluded from the named sample harness;
            // its numeric payload/member IDs are covered by InsertOp wire tests.
            Some(_pending) => {}
            None => {
                assert_eq!(
                    wire_decode::<crate::batch::BatchOp>(&numeric).unwrap(),
                    *value,
                    "{variant}: numeric roundtrip"
                );
            }
        }
    }
    assert!(!is_wire_mode());
}

/// Hand-built legacy externally-tagged named frame: fixmap {name: payload}.
/// No serializer output is used; every byte below is authored by hand.
fn named_frame(name: &str, payload: &[u8]) -> Vec<u8> {
    let mut out = vec![0x81];
    let bytes = name.as_bytes();
    assert!(bytes.len() < 32, "helper covers fixstr only");
    out.push(0xa0 | bytes.len() as u8);
    out.extend_from_slice(bytes);
    out.extend_from_slice(payload);
    out
}

/// The retired variants whose named forms the numeric decoder must refuse.
/// Mirrors the `named_only_refusal` set in the table test plus `Insert`.
const RETIRED_NAMED: &[&str] = &[
    "Read",
    "Insert",
    "Update",
    "Set",
    "Delete",
    "CreateIndex",
    "AddSchemaRule",
    "RemoveSchemaRule",
    "Batch",
    "ForEach",
];

#[test]
fn batch_op_numeric_refuses_each_retired_named_variant_frame() {
    // Hand-authored legacy named payload bodies for each retired variant,
    // carrying the causal field forms (paths, DVal scalars, slots) that made
    // the named shapes retire. The refusal fires at the string variant key,
    // so the payload only needs to be representative, but each frame is
    // still the full externally-tagged shape of its variant.
    let payloads: &[(&str, &[u8])] = &[
        // Read {"from":"x","select":{"items":[{"type":"all"}],"distinct":false}}
        (
            "Read",
            &[
                0x82, 0xa4, b'f', b'r', b'o', b'm', 0xa1, b'x', 0xa6, b's', b'e', b'l', b'e', b'c',
                b't', 0x82, 0xa5, b'i', b't', b'e', b'm', b's', 0x91, 0x81, 0xa4, b't', b'y', b'p',
                b'e', 0xa3, b'a', b'l', b'l', 0xa8, b'd', b'i', b's', b't', b'i', b'n', b'c', b't',
                0xc2,
            ],
        ),
        // Insert {"insert_into":"x","records_idmsgpack":[]}
        (
            "Insert",
            &[
                0x82, 0xab, b'i', b'n', b's', b'e', b'r', b't', b'_', b'i', b'n', b't', b'o', 0xa1,
                b'x', 0xb1, b'r', b'e', b'c', b'o', b'r', b'd', b's', b'_', b'i', b'd', b'm', b's',
                b'g', b'p', b'a', b'c', b'k', 0x90,
            ],
        ),
        // Update {"update":"x","set":1}
        (
            "Update",
            &[
                0x82, 0xa6, b'u', b'p', b'd', b'a', b't', b'e', 0xa1, b'x', 0xa3, b's', b'e', b't',
                0x01,
            ],
        ),
        // Set {"set":"x","key":1,"value":1}
        (
            "Set",
            &[
                0x83, 0xa3, b's', b'e', b't', 0xa1, b'x', 0xa3, b'k', b'e', b'y', 0x01, 0xa5, b'v',
                b'a', b'l', b'u', b'e', 0x01,
            ],
        ),
        // Delete {"delete_from":"x","where":{"op":"eq","field":["x"],"value":1}}
        (
            "Delete",
            &[
                0x82, 0xab, b'd', b'e', b'l', b'e', b't', b'e', b'_', b'f', b'r', b'o', b'm', 0xa1,
                b'x', 0xa5, b'w', b'h', b'e', b'r', b'e', 0x83, 0xa2, b'o', b'p', 0xa2, b'e', b'q',
                0xa5, b'f', b'i', b'e', b'l', b'd', 0x91, 0xa1, b'x', 0xa5, b'v', b'a', b'l', b'u',
                b'e', 0x01,
            ],
        ),
        // CreateIndex {"create_index":"x","fields":[]}
        (
            "CreateIndex",
            &[
                0x82, 0xab, b'c', b'r', b'e', b'a', b't', b'e', b'_', b'i', b'n', b'd', b'e', b'x',
                0xa1, b'x', 0xa6, b'f', b'i', b'e', b'l', b'd', b's', 0x90,
            ],
        ),
        // AddSchemaRule {"add_schema_rule":"x","rule":{"path":[],"type":"string"}}
        (
            "AddSchemaRule",
            &[
                0x82, 0xae, b'a', b'd', b'd', b'_', b's', b'c', b'h', b'e', b'm', b'a', b'_', b'r',
                b'u', b'l', b'e', 0xa1, b'x', 0xa4, b'r', b'u', b'l', b'e', 0x82, 0xa4, b'p', b'a',
                b't', b'h', 0x90, 0xa4, b't', b'y', b'p', b'e', 0xa6, b's', b't', b'r', b'i', b'n',
                b'g',
            ],
        ),
        // RemoveSchemaRule {"remove_schema_rule":"x","path":[]}
        (
            "RemoveSchemaRule",
            &[
                0x82, 0xb1, b'r', b'e', b'm', b'o', b'v', b'e', b'_', b's', b'c', b'h', b'e', b'm',
                b'a', b'_', b'r', b'u', b'l', b'e', 0xa1, b'x', 0xa4, b'p', b'a', b't', b'h', 0x90,
            ],
        ),
        // Batch {"batch":{"id":1}}
        (
            "Batch",
            &[
                0x81, 0xa5, b'b', b'a', b't', b'c', b'h', 0x81, 0xa2, b'i', b'd', 0x01,
            ],
        ),
        // ForEach {"over":1,"bind_row":0,"for_each":{"id":1}}
        (
            "ForEach",
            &[
                0x83, 0xa3, b'o', b'v', b'e', b'r', 0x01, 0xa8, b'b', b'i', b'n', b'd', b'_', b'r',
                b'o', b'w', 0x00, 0xa8, b'f', b'o', b'r', b'_', b'e', b'a', b'c', b'h', 0x81, 0xa2,
                b'i', b'd', 0x01,
            ],
        ),
    ];
    assert_eq!(RETIRED_NAMED.len(), 10);
    assert_eq!(payloads.len(), RETIRED_NAMED.len());
    for (name, payload) in payloads {
        assert!(
            RETIRED_NAMED.contains(name),
            "{name}: fixture list and retired set must agree"
        );
        let frame = named_frame(name, payload);
        let error = wire_decode::<crate::batch::BatchOp>(&frame).unwrap_err();
        assert!(
            matches!(error, StrictIdsError::InvalidIdentifier),
            "{name}: legacy named frame must be refused as an invalid variant key, got {error:?}"
        );
        assert!(
            !is_wire_mode(),
            "wire mode must be restored after every refusal"
        );
    }
}

#[test]
fn batch_op_hand_derived_numeric_bytes_pin_the_simple_payloads() {
    let cases = samples();
    let by_name = |name: &str| {
        cases
            .iter()
            .find(|(variant, _)| *variant == name)
            .map(|(_, value)| value)
            .unwrap()
    };
    // CreateDb {"create_db":"x"}: id 5, payload field 0, skipped defaults.
    assert_eq!(
        wire_encode(by_name("CreateDb")).unwrap(),
        &[0x81, 0x05, 0x81, 0x00, 0xa1, b'x']
    );
    // DropDb {"drop_db":"x"}: id 6.
    assert_eq!(
        wire_encode(by_name("DropDb")).unwrap(),
        &[0x81, 0x06, 0x81, 0x00, 0xa1, b'x']
    );
    // GetBufferConfig {"get_buffer_config":"x"}: id 19, repo defaults to "main" and serializes.
    assert_eq!(
        wire_encode(by_name("GetBufferConfig")).unwrap(),
        &[0x81, 0x13, 0x82, 0x00, 0xa1, b'x', 0x01, 0xa4, b'm', b'a', b'i', b'n']
    );
    // The three Cancel variants carry the bare scalar.
    assert_eq!(
        wire_encode(by_name("CancelRequest")).unwrap(),
        &[0x81, 0x58, 0x07]
    );
    assert_eq!(
        wire_encode(by_name("CancelTx")).unwrap(),
        &[0x81, 0x59, 0x07]
    );
    assert_eq!(
        wire_encode(by_name("CancelCursorAdmin")).unwrap(),
        &[0x81, 0x5a, 0x07]
    );
    // No named-produced bytes are used as an oracle; these vectors are numeric and hand-derived.
    assert_eq!(
        rmp_serde::to_vec_named(by_name("CancelRequest")).unwrap(),
        &[
            0x81, 0xae, b'c', b'a', b'n', b'c', b'e', b'l', b'_', b'r', b'e', b'q', b'u', b'e',
            b's', b't', 0x07
        ]
    );
    assert_eq!(
        rmp_serde::to_vec_named(by_name("CancelTx")).unwrap(),
        &[0x81, 0xa9, b'c', b'a', b'n', b'c', b'e', b'l', b'_', b't', b'x', 0x07]
    );
    assert_eq!(
        rmp_serde::to_vec_named(by_name("CancelCursorAdmin")).unwrap(),
        &[
            0x81, 0xb3, b'c', b'a', b'n', b'c', b'e', b'l', b'_', b'c', b'u', b'r', b's', b'o',
            b'r', b'_', b'a', b'd', b'm', b'i', b'n', 0x07
        ]
    );
}

#[test]
fn batch_op_numeric_rejects_invalid_external_shapes_with_typed_errors() {
    type DecodeError = StrictIdsError<rmp_serde::decode::Error>;
    type Probe = (&'static [u8], fn(&DecodeError) -> bool);
    // A valid CancelTx payload comes BEFORE every malformed probe.
    assert_eq!(
        wire_decode::<crate::batch::BatchOp>(&[0x81, 0x59, 0x07]).unwrap(),
        crate::batch::BatchOp::CancelTx(7)
    );
    let probes: &[Probe] = &[
        // a second map entry after a valid payload
        (&[0x82, 0x59, 0x07, 0x00, 0xc0], |e| {
            matches!(e, StrictIdsError::MultipleEntries)
        }),
        // trailing bytes
        (&[0x81, 0x59, 0x07, 0xff], |e| {
            matches!(e, StrictIdsError::Decode(_))
        }),
        // a bare string against a string map key
        (&[0x81, 0xa1, b'x', 0xc0], |e| {
            matches!(e, StrictIdsError::InvalidIdentifier)
        }),
        // a signed marker carrying a valid id
        (&[0x81, 0xd0, 0x59, 0x07], |e| {
            matches!(e, StrictIdsError::InvalidIdentifier)
        }),
        // an unknown unsigned id (93 and above)
        (&[0x81, 0x5d, 0xc0], |e| {
            matches!(e, StrictIdsError::InvalidIdentifier)
        }),
        // the empty map
        (&[0x80], |e| matches!(e, StrictIdsError::InvalidShape)),
        // nil
        (&[0xc0], |e| matches!(e, StrictIdsError::InvalidShape)),
        // a bare id of a payload variant
        (&[0x04], |e| matches!(e, StrictIdsError::InvalidShape)),
        // a positional array payload
        (&[0x81, 0x04, 0x91, 0xa1, b'x'], |e| {
            matches!(e, StrictIdsError::PositionalStruct)
        }),
    ];
    for (bytes, expected) in probes {
        let error = wire_decode::<crate::batch::BatchOp>(bytes).unwrap_err();
        assert!(expected(&error), "{error:?}");
        assert!(
            !is_wire_mode(),
            "wire mode must be restored after every error"
        );
    }
}
