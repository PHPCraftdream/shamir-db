//! Coverage ledger tying the `shamir` language to the OQL/DDL `BatchOp`
//! enum: every variant is `Exposed` (named shamir builtin(s)) or
//! `NotExposed` (reason). The exhaustive wildcard-free `match` in
//! [`classify`] is the ledger — a new `BatchOp` variant fails this file's
//! compile until classified, a removed variant fails at its stale arm.
//! Evidence: guest gateway `db_gateway.rs` — single-op path builds only
//! Read/Insert, `db_execute` refuses Call, scope-binds the five data ops
//! and never grants admin authority.

use shamir_lang::{compile, CompileOptions, Stage};
use shamir_query_types::admin::activity::ListActivityReq;
use shamir_query_types::admin::shape_stats::{ListShapeStatsReq, ResetShapeStatsReq};
use shamir_query_types::admin::types::schema_migration::{
    SchemaMigrationAdminOp, SchemaMigrationStatusRequest, SchemaMigrationTarget,
};
use shamir_query_types::admin::{
    AccessTreeOp, ActivityKind, ActivityScope, AddGroupMemberOp, AddSchemaRuleOp,
    AlterBufferConfigOp, AlterSubscriptionOp, BackupStatusOp, BindValidatorOp, BufferConfigDto,
    BufferConfigPatch, CancelBackupOp, CancelExportOp, ChgrpOp, ChmodOp, ChownOp, CreateDbOp,
    CreateFunctionFolderOp, CreateFunctionOp, CreateGroupOp, CreateIndexOp, CreatePublicationOp,
    CreateReplicationProfileOp, CreateRepoOp, CreateSubscriptionOp, CreateTableOp,
    CreateValidatorOp, DescribeFunctionOp, DescribeRepoOp, DescribeTableOp, DropDbOp,
    DropFunctionOp, DropIndexOp, DropPublicationOp, DropReplicationProfileOp, DropRepoOp,
    DropSubscriptionOp, DropTableOp, DropValidatorOp, ExportFunctionOp, ExportStatusOp,
    GetBufferConfigOp, GetTableSchemaOp, GroupRef, InternerDumpOp, InternerTouchOp, ListOp,
    ListPublicationsOp, ListSubscriptionsOp, ListValidatorsOp, MigrationStatusOp, PurgeHistoryOp,
    PurgeScope, RemoveGroupMemberOp, RemoveSchemaRuleOp, RenameDbOp, RenameFunctionFolderOp,
    RenameFunctionOp, RenameGroupOp, RenameIndexOp, RenameRepoOp, RenameTableOp, RenameValidatorOp,
    ReplicationStatusOp, RequestExecId, ResourceRef, Retention, RollbackMigrationOp,
    SetBufferConfigOp, SetRetentionOp, SetTableSchemaOp, StartBackupOp, StartExportOp,
    StartMigrationOp, SubAction, UnbindValidatorOp,
};
use shamir_query_types::auth::{CreateUserOp, DropUserOp, GrantRoleOp, RevokeRoleOp, SecretString};
use shamir_query_types::batch::{BatchOp, BatchRequest, ForEachOp, SubBatchOp};
use shamir_query_types::call::CallOp;
use shamir_query_types::filter::{Filter, FilterValue};
use shamir_query_types::read::{BindingSlot, FieldId, FieldTarget, IdPath, ReadQuery};
use shamir_query_types::subscribe::{
    DeliverMode, EventMask, SubscribeOp, SubscriptionSource, UnsubscribeOp,
};
use shamir_query_types::wire::CursorId;
use shamir_query_types::write::{DVal, DeleteOp, InsertOp, SetOp, UpdateOp};
use shamir_query_types::DurabilityOverride;
use shamir_query_types::TableRef;

/// One classification per `BatchOp` variant.
enum Classification {
    /// The named shamir builtin(s) lower to this variant.
    Exposed(&'static str),
    /// Not reachable from a guest procedure, with the reason.
    NotExposed(&'static str),
}

/// Shared reason: admin/DDL/auth/migration/repl/backup/export/cancel ops.
const ADMIN_REASON: &str =
    "admin/DDL-plane operation; shamir procedures are data-plane only and the guest gateway never grants admin authority";

/// The coverage ledger itself: ONE exhaustive match, no wildcard arm.
///
/// A new `BatchOp` variant is a compile error here until it is classified;
/// a removed variant is a compile error at its stale arm.
fn classify(op: &BatchOp) -> Classification {
    match op {
        BatchOp::Read(_) => Classification::Exposed("db_get / db_query / batch_read"),
        BatchOp::Insert(_) => Classification::Exposed("db_insert / batch_insert"),
        BatchOp::Update(_) => Classification::Exposed("batch_update"),
        BatchOp::Set(_) => Classification::NotExposed(
            "gap: the guest gateway scope-binds Set, but shamir has no upsert builtin; classify once upsert reaches the language",
        ),
        BatchOp::Delete(_) => Classification::Exposed("batch_delete"),
        BatchOp::CreateDb(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::DropDb(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::CreateRepo(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::DropRepo(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::RenameRepo(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::AlterRepo(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::RenameDb(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::CreateTable(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::DropTable(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::RenameTable(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::CreateIndex(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::DropIndex(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::RenameIndex(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::SetBufferConfig(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::GetBufferConfig(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::AlterBufferConfig(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::List(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::StartMigration(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::CommitMigration(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::RollbackMigration(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::MigrationStatus(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::CreateUser(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::DropUser(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::GrantRole(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::RevokeRole(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::Chmod(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::Chown(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::Chgrp(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::CreateGroup(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::DropGroup(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::RenameGroup(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::AddGroupMember(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::RemoveGroupMember(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::AccessTree(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::CreateFunction(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::DropFunction(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::RenameFunction(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::DescribeFunction(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::ExportFunction(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::CheckFunction(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::AlterFunction(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::CreateValidator(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::DropValidator(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::RenameValidator(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::BindValidator(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::UnbindValidator(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::ListValidators(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::SetTableSchema(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::AddSchemaRule(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::RemoveSchemaRule(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::GetTableSchema(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::DescribeTable(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::DescribeRepo(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::CreateFunctionFolder(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::RenameFunctionFolder(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::InternerDump(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::InternerTouch(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::PurgeHistory(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::SetRetention(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::ChangesSince(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::Call(_) => Classification::NotExposed(
            "gap: shamir has the checked call builtin, but the guest db_execute gateway explicitly refuses BatchOp::Call; classify once the gateway accepts calls",
        ),
        BatchOp::Batch(_) => Classification::NotExposed(
            "nested batch nesting is a wire/tx scoping construct; a guest builds flat batches through the batch builder",
        ),
        BatchOp::ForEach(_) => Classification::NotExposed(
            "data-dependent loop is a server-side batch construct, not reachable from a guest procedure",
        ),
        BatchOp::Subscribe(_) => Classification::NotExposed(
            "event subscription is a session-level construct outside the guest data plane",
        ),
        BatchOp::Unsubscribe(_) => Classification::NotExposed(
            "event subscription is a session-level construct outside the guest data plane",
        ),
        BatchOp::CreateReplicationProfile(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::DropReplicationProfile(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::CreatePublication(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::DropPublication(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::CreateSubscription(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::DropSubscription(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::AlterSubscription(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::ListPublications(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::ListSubscriptions(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::ReplicationStatus(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::ApplicationSchema(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::StartBackup(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::BackupStatus(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::CancelBackup(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::ListActivity(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::StartExport(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::ExportStatus(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::CancelExport(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::CancelRequest(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::CancelTx(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::CancelCursorAdmin(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::ListShapeStats(_) => Classification::NotExposed(ADMIN_REASON),
        BatchOp::ResetShapeStats(_) => Classification::NotExposed(ADMIN_REASON),
    }
}

/// The enum variant name behind a value, derived from its `Debug` output.
fn variant_name(op: &BatchOp) -> String {
    let full = format!("{op:?}");
    full.split('(').next().unwrap().to_owned()
}

/// A 17th-field path, mirroring the wire-oracle sample convention.
fn field_path() -> IdPath {
    IdPath::new(vec![FieldId::new(17).unwrap()]).unwrap()
}

/// Minimal typed nested `BatchRequest` (empty queries, no scopes).
fn sample_request() -> BatchRequest {
    BatchRequest {
        id: 1,
        name: None,
        transactional: false,
        isolation: None,
        durability: None,
        index_visibility: None,
        visibility_wait: None,
        queries: Default::default(),
        return_all: true,
        return_only: None,
        limits: Default::default(),
        interner_epochs: Default::default(),
        scopes: Vec::new(),
    }
}

/// Every `BatchOp` variant exactly once, via real builders.
fn all_variants() -> Vec<BatchOp> {
    let path = field_path();
    let mut v = Vec::with_capacity(93);
    v.push(BatchOp::Read(ReadQuery::new("t")));
    v.push(BatchOp::Insert(InsertOp {
        insert_into: TableRef::new("t"),
        records_idmsgpack: vec![],
        select: None,
        on_conflict: None,
    }));
    v.push(BatchOp::Update(UpdateOp {
        update: TableRef::new("t"),
        where_clause: None,
        set: DVal::Int(1),
        select: None,
        expected_version: None,
    }));
    v.push(BatchOp::Set(SetOp {
        set: TableRef::new("t"),
        key: DVal::Int(1),
        value: DVal::Int(1),
    }));
    v.push(BatchOp::Delete(DeleteOp {
        delete_from: TableRef::new("t"),
        where_clause: Filter::Eq {
            field: FieldTarget::Source(path.clone()),
            value: FilterValue::Int(1),
        },
        select: None,
        expected_version: None,
    }));
    v.push(BatchOp::CreateDb(CreateDbOp {
        create_db: "d".into(),
        if_not_exists: false,
    }));
    v.push(BatchOp::DropDb(DropDbOp {
        drop_db: "d".into(),
        hmac: None,
        cascade: false,
        if_exists: false,
    }));
    v.push(BatchOp::CreateRepo(CreateRepoOp {
        create_repo: "r".into(),
        engine: None,
        path: None,
        tables: vec![],
        if_not_exists: false,
        durability: None,
    }));
    v.push(BatchOp::DropRepo(DropRepoOp {
        drop_repo: "r".into(),
        hmac: None,
        cascade: false,
        if_exists: false,
    }));
    v.push(BatchOp::RenameRepo(RenameRepoOp {
        rename_repo: "r".into(),
        to: "r2".into(),
    }));
    v.push(BatchOp::AlterRepo(AlterRepoOp {
        alter_repo: "r".into(),
        durability: Some(DurabilityOverride::default()),
    }));
    v.push(BatchOp::RenameDb(RenameDbOp {
        rename_db: "d".into(),
        to: "d2".into(),
    }));
    v.push(BatchOp::CreateTable(CreateTableOp {
        create_table: "t".into(),
        repo: "m".into(),
        if_not_exists: false,
        retention: None,
        schema: None,
    }));
    v.push(BatchOp::DropTable(DropTableOp {
        drop_table: "t".into(),
        repo: "m".into(),
        hmac: None,
        if_exists: false,
        cascade: false,
    }));
    v.push(BatchOp::RenameTable(RenameTableOp {
        rename_table: "t".into(),
        to: "t2".into(),
        repo: "m".into(),
    }));
    v.push(BatchOp::CreateIndex(CreateIndexOp {
        create_index: "i".into(),
        table: "t".into(),
        fields: vec![path.clone()],
        unique: false,
        sorted: false,
        repo: "m".into(),
        index_type: None,
        fts_tokenizer: None,
        fts_language: None,
        functional_op: None,
        functional_args: None,
        vector_dim: None,
        vector_metric: None,
        vector_quantization: None,
        include: vec![],
        if_not_exists: false,
    }));
    v.push(BatchOp::DropIndex(DropIndexOp {
        drop_index: "i".into(),
        table: "t".into(),
        repo: "m".into(),
        hmac: None,
        if_exists: false,
        request_id: None,
    }));
    v.push(BatchOp::RenameIndex(RenameIndexOp {
        rename_index: "i".into(),
        to: "i2".into(),
        table: "t".into(),
        repo: "m".into(),
        if_exists: false,
        request_id: None,
    }));
    v.push(BatchOp::SetBufferConfig(SetBufferConfigOp {
        set_buffer_config: "r".into(),
        repo: "m".into(),
        config: BufferConfigDto {
            max_bytes: 1,
            max_entries: 1,
            ttl_ms: None,
            flush_interval_ms: 1,
            flush_batch_size: 1,
        },
    }));
    v.push(BatchOp::GetBufferConfig(GetBufferConfigOp {
        get_buffer_config: "r".into(),
        repo: "m".into(),
    }));
    v.push(BatchOp::AlterBufferConfig(AlterBufferConfigOp {
        alter_buffer_config: "r".into(),
        repo: "m".into(),
        patch: BufferConfigPatch::default(),
    }));
    v.push(BatchOp::List(ListOp::Databases));
    v.push(BatchOp::StartMigration(StartMigrationOp {
        start_migration: "r".into(),
        repo: "m".into(),
        dst_repo: "r2".into(),
        dst_engine: "e".into(),
        dst_path: None,
        hmac: None,
    }));
    v.push(BatchOp::CommitMigration(CommitMigrationOp {
        commit_migration: "r".into(),
        hmac: None,
    }));
    v.push(BatchOp::RollbackMigration(RollbackMigrationOp {
        rollback_migration: "r".into(),
        hmac: None,
    }));
    v.push(BatchOp::MigrationStatus(MigrationStatusOp {
        migration_status: "r".into(),
    }));
    v.push(BatchOp::CreateUser(CreateUserOp {
        create_user: "u".into(),
        password: SecretString::new(String::new()),
        roles: vec![],
        database: None,
        hmac: None,
    }));
    v.push(BatchOp::DropUser(DropUserOp {
        drop_user: "u".into(),
        hmac: None,
        if_exists: false,
    }));
    v.push(BatchOp::GrantRole(GrantRoleOp {
        grant_role: "r".into(),
        user: "u".into(),
        hmac: None,
    }));
    v.push(BatchOp::RevokeRole(RevokeRoleOp {
        revoke_role: "r".into(),
        user: "u".into(),
        hmac: None,
    }));
    v.push(BatchOp::Chmod(ChmodOp {
        chmod: ResourceRef::Database {
            database: "d".into(),
        },
        mode: 448,
        hmac: None,
    }));
    v.push(BatchOp::Chown(ChownOp {
        chown: ResourceRef::Database {
            database: "d".into(),
        },
        owner: 1,
        hmac: None,
    }));
    v.push(BatchOp::Chgrp(ChgrpOp {
        chgrp: ResourceRef::Database {
            database: "d".into(),
        },
        group: None,
        hmac: None,
    }));
    v.push(BatchOp::CreateGroup(CreateGroupOp {
        create_group: "g".into(),
        hmac: None,
    }));
    v.push(BatchOp::DropGroup(DropGroupOp {
        drop_group: GroupRef::Id { id: 1 },
        if_exists: false,
        hmac: None,
    }));
    v.push(BatchOp::RenameGroup(RenameGroupOp {
        rename_group: GroupRef::Id { id: 1 },
        to: "g2".into(),
        hmac: None,
    }));
    v.push(BatchOp::AddGroupMember(AddGroupMemberOp {
        add_group_member: GroupRef::Id { id: 1 },
        user: 1,
        hmac: None,
    }));
    v.push(BatchOp::RemoveGroupMember(RemoveGroupMemberOp {
        remove_group_member: GroupRef::Id { id: 1 },
        user: 1,
        hmac: None,
    }));
    v.push(BatchOp::AccessTree(AccessTreeOp {
        access_tree: true,
        depth: None,
        db: None,
    }));
    v.push(BatchOp::CreateFunction(CreateFunctionOp {
        create_function: "f".into(),
        source: None,
        wasm: None,
        replace: false,
        visibility: None,
        security: None,
        secret_grants: vec![],
        net_grants: vec![],
        lang: None,
        optimize: None,
        hmac: None,
    }));
    v.push(BatchOp::DropFunction(DropFunctionOp {
        drop_function: "f".into(),
        if_exists: false,
        hmac: None,
    }));
    v.push(BatchOp::RenameFunction(RenameFunctionOp {
        rename_function: "f".into(),
        to: "f2".into(),
    }));
    v.push(BatchOp::DescribeFunction(DescribeFunctionOp {
        describe_function: "f".into(),
    }));
    v.push(BatchOp::ExportFunction(ExportFunctionOp {
        export_function: "f".into(),
    }));
    v.push(BatchOp::CheckFunction(CheckFunctionOp {
        check_function: shamir_query_types::admin::CheckFunctionSpec {
            lang: None,
            wasm: None,
            source: None,
            optimize: None,
        },
    }));
    v.push(BatchOp::AlterFunction(AlterFunctionOp {
        alter_function: "f".into(),
        optimize: "now".into(),
    }));
    v.push(BatchOp::CreateValidator(CreateValidatorOp {
        create_validator: "v".into(),
        source: None,
        wasm: None,
        replace: false,
        hmac: None,
    }));
    v.push(BatchOp::DropValidator(DropValidatorOp {
        drop_validator: "v".into(),
        if_exists: false,
        hmac: None,
    }));
    v.push(BatchOp::RenameValidator(RenameValidatorOp {
        rename_validator: "v".into(),
        to: "v2".into(),
    }));
    v.push(BatchOp::BindValidator(BindValidatorOp {
        bind_validator: "v".into(),
        db: "d".into(),
        repo: "m".into(),
        table: "t".into(),
        ops: vec![],
        priority: 1,
    }));
    v.push(BatchOp::UnbindValidator(UnbindValidatorOp {
        unbind_validator: "v".into(),
        db: "d".into(),
        repo: "m".into(),
        table: "t".into(),
    }));
    v.push(BatchOp::ListValidators(ListValidatorsOp {
        list_validators: "v".into(),
        db: "d".into(),
        repo: "m".into(),
    }));
    v.push(BatchOp::SetTableSchema(SetTableSchemaOp {
        set_table_schema: "t".into(),
        repo: "m".into(),
        schema: vec![],
        expected_version: None,
    }));
    v.push(BatchOp::AddSchemaRule(AddSchemaRuleOp {
        add_schema_rule: "t".into(),
        repo: "m".into(),
        rule: shamir_query_types::admin::FieldRuleDto {
            path: path.clone(),
            r#type: "string".into(),
            constraints: shamir_query_types::admin::ConstraintsDto::default(),
            keyset_safe: false,
        },
    }));
    v.push(BatchOp::RemoveSchemaRule(RemoveSchemaRuleOp {
        remove_schema_rule: "t".into(),
        repo: "m".into(),
        path,
    }));
    v.push(BatchOp::GetTableSchema(GetTableSchemaOp {
        get_table_schema: "t".into(),
        repo: "m".into(),
    }));
    v.push(BatchOp::DescribeTable(DescribeTableOp {
        describe_table: "t".into(),
        repo: "m".into(),
    }));
    v.push(BatchOp::DescribeRepo(DescribeRepoOp {
        describe_repo: "r".into(),
        repo: "m".into(),
    }));
    v.push(BatchOp::CreateFunctionFolder(CreateFunctionFolderOp {
        create_function_folder: vec![],
    }));
    v.push(BatchOp::RenameFunctionFolder(RenameFunctionFolderOp {
        rename_function_folder: vec![],
        to: vec![],
    }));
    v.push(BatchOp::InternerDump(InternerDumpOp {
        interner_dump: "m".into(),
        since: None,
        incarnation: Some([0u8; 16]),
    }));
    v.push(BatchOp::InternerTouch(InternerTouchOp {
        interner_touch: "m".into(),
        names: vec!["age".into()],
        incarnation: [0u8; 16],
    }));
    v.push(BatchOp::PurgeHistory(PurgeHistoryOp {
        purge_history: "t".into(),
        repo: "m".into(),
        scope: PurgeScope::OlderThanAge { age_secs: 1 },
        hmac: None,
    }));
    v.push(BatchOp::SetRetention(SetRetentionOp {
        set_retention: "t".into(),
        repo: "m".into(),
        retention: Retention::default(),
        hmac: None,
    }));
    v.push(BatchOp::ChangesSince(ChangesSinceOp {
        changes_since: 1,
        repo: "m".into(),
        limit: None,
    }));
    v.push(BatchOp::Call(CallOp {
        call: "f".into(),
        params: vec![],
        repo: "m".into(),
    }));
    v.push(BatchOp::Batch(SubBatchOp {
        batch: sample_request(),
        bind: Default::default(),
    }));
    v.push(BatchOp::ForEach(ForEachOp {
        over: FilterValue::Int(1),
        bind_row: BindingSlot(0),
        batch: sample_request(),
    }));
    v.push(BatchOp::Subscribe(SubscribeOp {
        subscribe: vec![SubscriptionSource {
            table: TableRef::new("t"),
            filter: None,
            events: EventMask::All,
        }],
        deliver: DeliverMode::Records,
        initial: false,
        from_version: None,
    }));
    v.push(BatchOp::Unsubscribe(UnsubscribeOp { unsubscribe: 1 }));
    v.push(BatchOp::CreateReplicationProfile(
        CreateReplicationProfileOp {
            create_replication_profile: "p".into(),
            streams: vec![],
        },
    ));
    v.push(BatchOp::DropReplicationProfile(DropReplicationProfileOp {
        drop_replication_profile: "p".into(),
        hmac: None,
    }));
    v.push(BatchOp::CreatePublication(CreatePublicationOp {
        create_publication: "p".into(),
        scopes: vec![],
    }));
    v.push(BatchOp::DropPublication(DropPublicationOp {
        drop_publication: "p".into(),
        hmac: None,
    }));
    v.push(BatchOp::CreateSubscription(CreateSubscriptionOp {
        create_subscription: "s".into(),
        upstream: "u".into(),
        publication: "p".into(),
        profile: "p".into(),
        paused: false,
    }));
    v.push(BatchOp::DropSubscription(DropSubscriptionOp {
        drop_subscription: "s".into(),
        hmac: None,
    }));
    v.push(BatchOp::AlterSubscription(AlterSubscriptionOp {
        alter_subscription: "s".into(),
        action: SubAction::Pause,
    }));
    v.push(BatchOp::ListPublications(ListPublicationsOp {
        list_publications: true,
    }));
    v.push(BatchOp::ListSubscriptions(ListSubscriptionsOp {
        list_subscriptions: true,
    }));
    v.push(BatchOp::ReplicationStatus(ReplicationStatusOp {
        replication_status: true,
    }));
    v.push(BatchOp::ApplicationSchema(
        SchemaMigrationAdminOp::ApplicationSchemaStatus(SchemaMigrationStatusRequest {
            protocol_version: 1,
            target: SchemaMigrationTarget {
                database_identity: "8DfbjXLth7APvt3qQPgtf".parse().unwrap(),
            },
        }),
    ));
    v.push(BatchOp::StartBackup(StartBackupOp {
        start_backup: true,
        to: "dst".into(),
    }));
    v.push(BatchOp::BackupStatus(BackupStatusOp {
        backup_status: true,
    }));
    v.push(BatchOp::CancelBackup(CancelBackupOp {
        cancel_backup: true,
    }));
    v.push(BatchOp::ListActivity(ListActivityReq {
        scope: ActivityScope::All,
        kind: ActivityKind::Sessions,
        limit: None,
        continuation: None,
    }));
    v.push(BatchOp::StartExport(StartExportOp {
        start_export: true,
        database: "d".into(),
        repo: None,
        table: None,
        schema_only: false,
        include_artifacts: false,
    }));
    v.push(BatchOp::ExportStatus(ExportStatusOp {
        export_status: true,
    }));
    v.push(BatchOp::CancelExport(CancelExportOp {
        cancel_export: true,
    }));
    v.push(BatchOp::CancelRequest(RequestExecId(1)));
    v.push(BatchOp::CancelTx(1));
    v.push(BatchOp::CancelCursorAdmin(CursorId(1)));
    v.push(BatchOp::ListShapeStats(ListShapeStatsReq {
        repo: "m".into(),
        limit: None,
    }));
    v.push(BatchOp::ResetShapeStats(ResetShapeStatsReq {
        repo: "m".into(),
    }));
    v
}

/// One minimal procedure per `Exposed` variant: the probe must compile at
/// the `Procedures` stage, proving every named builtin exists and lowers
/// to this variant.
fn probe_sources() -> Vec<(&'static str, &'static str)> {
    vec![
        (
            "Read",
            "@entry procedure p(key: i64) -> i64 { let u: { id: i64 }? = db_get(\"users\", key); let rows: [{ id: i64 }] = db_query(\"users\", null); const b = batch_read(batch(), \"u\", \"users\", { role: \"admin\" }); const resp = db_execute(request(b)); const read: [{ id: i64 }]? = response_rows(resp, \"u\"); if (is_null(u)) { return 0; } return to_i64(len(rows)) + to_i64(len(unwrap(read))); }",
        ),
        (
            "Insert",
            "@entry procedure p() -> i64 { let stored: { id: i64 } = db_insert(\"users\", { id: 1 }); const b = batch_insert(batch(), \"i\", \"users\", { name: \"Zed\" }); const resp = db_execute(request(b)); return stored.id; }",
        ),
        (
            "Update",
            "@entry procedure p() -> i64 { const b = batch_update(batch(), \"u\", \"users\", { id: 1 }, { name: \"x\" }); const resp = db_execute(request(b)); let count: i64? = response_affected(resp, \"u\"); return is_null(count) ? 0 : unwrap(count); }",
        ),
        (
            "Delete",
            "@entry procedure p() -> i64 { const b = batch_delete(batch(), \"d\", \"users\", { id: 1 }); const resp = db_execute(request(b)); let count: i64? = response_affected(resp, \"d\"); return is_null(count) ? 0 : unwrap(count); }",
        ),
    ]
}

fn probe_options() -> CompileOptions {
    CompileOptions {
        stage: Stage::Procedures,
        ..CompileOptions::default()
    }
}

#[test]
fn every_exposed_builtin_probe_compiles() {
    let options = probe_options();
    for (name, source) in probe_sources() {
        let error = match compile(source, &options) {
            Ok(_) => continue,
            Err(error) => error,
        };
        panic!(
            "classify BatchOp::{name} for shamir: expose it through a builtin, \
             or declare it NotExposed with a reason; probe refused: {error:?}"
        );
    }
}

#[test]
fn every_notexposed_reason_is_substantive() {
    for op in all_variants() {
        if let Classification::NotExposed(reason) = classify(&op) {
            assert!(
                reason.len() >= 20,
                "BatchOp::{}: NotExposed reason must be a substantive sentence",
                variant_name(&op)
            );
        }
    }
}

#[test]
fn classification_is_total() {
    let ledger = all_variants();
    let mut names: Vec<String> = ledger.iter().map(variant_name).collect();
    assert_eq!(
        ledger.len(),
        93,
        "BatchOp variant count changed; update all_variants() and classify()"
    );
    names.sort();
    names.dedup();
    assert_eq!(
        names.len(),
        93,
        "all_variants() must list every BatchOp variant exactly once"
    );
}
