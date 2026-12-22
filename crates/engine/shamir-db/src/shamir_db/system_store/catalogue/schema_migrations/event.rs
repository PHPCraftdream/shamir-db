use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use shamir_types::access::Actor;
use shamir_types::types::record_id::RecordId;

use super::DatabaseIdentity;
use crate::{DbError, DbResult};
use shamir_query_types::admin::types::schema_migration::{
    SchemaMigrationBody, SchemaMigrationFunctionDependencies, SchemaMigrationMetadata,
    SchemaMigrationOp,
};
use shamir_query_types::admin::{
    AddSchemaRuleOp, AlterFunctionOp, BindValidatorOp, CheckFunctionOp, CreateFunctionOp,
    CreateIndexOp, CreateTableOp, CreateValidatorOp, DropFunctionOp, DropIndexOp, DropTableOp,
    DropValidatorOp, RemoveSchemaRuleOp, RenameFunctionOp, RenameIndexOp, RenameTableOp,
    RenameValidatorOp, SetTableSchemaOp, UnbindValidatorOp,
};
use shamir_query_types::wire::codec::{local_decode, local_encode};

pub const JOURNAL_EVENT_VERSION: u16 = 1;
pub const JOURNAL_RECORD_VERSION: u16 = 1;

#[derive(Clone, Debug)]
pub(super) struct JournalEventInput {
    pub identity: DatabaseIdentity,
    pub sequence: u64,
    pub migration: SchemaMigrationMetadata,
    pub checksum: [u8; 32],
    pub kind: JournalEventKind,
    pub body: Option<SchemaMigrationBody>,
    pub operation_index: Option<u32>,
    pub evidence: Option<String>,
    pub fence_generation: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FormatEpoch {
    Unknown,
    Known(u64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JournalEventKind {
    Started,
    OperationIntent,
    OperationComplete,
    Applied,
    InDoubt,
    Failed,
    RecoveryAcquired,
    FenceReleased,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JournalEvent<B = SchemaMigrationBody> {
    pub version: u16,
    pub event_id: String,
    pub database_identity: DatabaseIdentity,
    pub sequence: u64,
    pub migration: SchemaMigrationMetadata,
    pub checksum: [u8; 32],
    pub kind: JournalEventKind,
    pub body: Option<B>,
    pub timestamp_unix_micros: u64,
    pub actor: String,
    pub server_version: String,
    pub format_epoch: FormatEpoch,
    pub operation_index: Option<u32>,
    pub operation_identity: Option<String>,
    pub evidence: Option<String>,
    pub fence_generation: u64,
}

/// Body of a journal row written before the numeric conversion: its operations
/// are stored as named `{operation, payload}` maps. Local stored history only;
/// nothing on the network decodes it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct NamedJournalBody {
    metadata: SchemaMigrationMetadata,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    function_dependencies: Vec<SchemaMigrationFunctionDependencies>,
    operations: Vec<NamedJournalOp>,
}

/// Stored named spelling of [`SchemaMigrationOp`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "operation", content = "payload", rename_all = "snake_case")]
enum NamedJournalOp {
    CreateTable(Box<CreateTableOp>),
    DropTable(Box<DropTableOp>),
    RenameTable(Box<RenameTableOp>),
    CreateIndex(Box<CreateIndexOp>),
    DropIndex(Box<DropIndexOp>),
    RenameIndex(Box<RenameIndexOp>),
    SetTableSchema(Box<SetTableSchemaOp>),
    AddSchemaRule(Box<AddSchemaRuleOp>),
    RemoveSchemaRule(Box<RemoveSchemaRuleOp>),
    CreateFunction(Box<CreateFunctionOp>),
    DropFunction(Box<DropFunctionOp>),
    RenameFunction(Box<RenameFunctionOp>),
    CheckFunction(Box<CheckFunctionOp>),
    AlterFunction(Box<AlterFunctionOp>),
    CreateValidator(Box<CreateValidatorOp>),
    DropValidator(Box<DropValidatorOp>),
    RenameValidator(Box<RenameValidatorOp>),
    BindValidator(Box<BindValidatorOp>),
    UnbindValidator(Box<UnbindValidatorOp>),
}

impl From<NamedJournalOp> for SchemaMigrationOp {
    fn from(operation: NamedJournalOp) -> Self {
        match operation {
            NamedJournalOp::CreateTable(op) => Self::CreateTable(op),
            NamedJournalOp::DropTable(op) => Self::DropTable(op),
            NamedJournalOp::RenameTable(op) => Self::RenameTable(op),
            NamedJournalOp::CreateIndex(op) => Self::CreateIndex(op),
            NamedJournalOp::DropIndex(op) => Self::DropIndex(op),
            NamedJournalOp::RenameIndex(op) => Self::RenameIndex(op),
            NamedJournalOp::SetTableSchema(op) => Self::SetTableSchema(op),
            NamedJournalOp::AddSchemaRule(op) => Self::AddSchemaRule(op),
            NamedJournalOp::RemoveSchemaRule(op) => Self::RemoveSchemaRule(op),
            NamedJournalOp::CreateFunction(op) => Self::CreateFunction(op),
            NamedJournalOp::DropFunction(op) => Self::DropFunction(op),
            NamedJournalOp::RenameFunction(op) => Self::RenameFunction(op),
            NamedJournalOp::CheckFunction(op) => Self::CheckFunction(op),
            NamedJournalOp::AlterFunction(op) => Self::AlterFunction(op),
            NamedJournalOp::CreateValidator(op) => Self::CreateValidator(op),
            NamedJournalOp::DropValidator(op) => Self::DropValidator(op),
            NamedJournalOp::RenameValidator(op) => Self::RenameValidator(op),
            NamedJournalOp::BindValidator(op) => Self::BindValidator(op),
            NamedJournalOp::UnbindValidator(op) => Self::UnbindValidator(op),
        }
    }
}

impl From<NamedJournalBody> for SchemaMigrationBody {
    fn from(body: NamedJournalBody) -> Self {
        Self {
            metadata: body.metadata,
            function_dependencies: body.function_dependencies,
            operations: body.operations.into_iter().map(Into::into).collect(),
        }
    }
}

impl From<JournalEvent<NamedJournalBody>> for JournalEvent {
    fn from(event: JournalEvent<NamedJournalBody>) -> Self {
        Self {
            version: event.version,
            event_id: event.event_id,
            database_identity: event.database_identity,
            sequence: event.sequence,
            migration: event.migration,
            checksum: event.checksum,
            kind: event.kind,
            body: event.body.map(Into::into),
            timestamp_unix_micros: event.timestamp_unix_micros,
            actor: event.actor,
            server_version: event.server_version,
            format_epoch: event.format_epoch,
            operation_index: event.operation_index,
            operation_identity: event.operation_identity,
            evidence: event.evidence,
            fence_generation: event.fence_generation,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SchemaMigrationContext {
    actor: Actor,
    format_epoch: FormatEpoch,
}

impl SchemaMigrationContext {
    pub fn new(actor: Actor, format_epoch: FormatEpoch) -> Self {
        Self {
            actor,
            format_epoch,
        }
    }

    pub fn actor(&self) -> &Actor {
        &self.actor
    }
    pub fn epoch(&self) -> &FormatEpoch {
        &self.format_epoch
    }
}

impl Default for SchemaMigrationContext {
    fn default() -> Self {
        Self::new(Actor::System, FormatEpoch::Unknown)
    }
}

impl JournalEvent {
    pub(super) fn new(input: JournalEventInput, context: &SchemaMigrationContext) -> Self {
        let operation_identity = input
            .operation_index
            .map(|index| format!("{}:{}:{index}", input.migration.id, input.migration.ordinal));
        let timestamp_unix_micros = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_micros()
            .try_into()
            .unwrap_or(u64::MAX);
        Self {
            version: JOURNAL_EVENT_VERSION,
            event_id: RecordId::new().to_string(),
            database_identity: input.identity,
            sequence: input.sequence,
            migration: input.migration,
            checksum: input.checksum,
            kind: input.kind,
            body: input.body,
            timestamp_unix_micros,
            actor: context.actor.to_string(),
            server_version: env!("CARGO_PKG_VERSION").to_string(),
            format_epoch: context.format_epoch.clone(),
            operation_index: input.operation_index,
            operation_identity,
            evidence: input.evidence,
            fence_generation: input.fence_generation,
        }
    }

    pub(super) fn validate_envelope(&self, row_id: &str) -> DbResult<()> {
        if self.version != JOURNAL_EVENT_VERSION {
            return Err(DbError::Internal(format!(
                "schema migration journal row {row_id}: unknown mandatory event version {}",
                self.version
            )));
        }
        self.migration.validate().map_err(|error| {
            DbError::Internal(format!(
                "schema migration journal row {row_id}: invalid migration metadata: {error}"
            ))
        })?;
        if self.sequence == 0
            || self.fence_generation == 0
            || self.event_id.parse::<RecordId>().is_err()
            || self.migration.id.trim().is_empty()
            || self.migration.ordinal == 0
        {
            return Err(DbError::Internal(format!(
                "schema migration journal row {row_id}: invalid sequence, fence, or migration metadata"
            )));
        }
        let body_required = matches!(
            self.kind,
            JournalEventKind::Started | JournalEventKind::RecoveryAcquired
        );
        let operation_required = matches!(
            self.kind,
            JournalEventKind::OperationIntent | JournalEventKind::OperationComplete
        );
        let evidence_required = matches!(
            self.kind,
            JournalEventKind::OperationComplete
                | JournalEventKind::Applied
                | JournalEventKind::InDoubt
                | JournalEventKind::Failed
        );
        let evidence_present = self
            .evidence
            .as_deref()
            .is_some_and(|value| !value.is_empty());
        // An operation intent may record its pre-state as evidence (resume
        // reconcile, R1c step 2b-3b); absence stays valid for every earlier
        // journal.
        let evidence_optional = matches!(self.kind, JournalEventKind::OperationIntent);
        // An in-doubt marker may name the operation it blocks (resume
        // reconcile, R1c step 2b-3b); the open-time marker carries none.
        let operation_allowed = operation_required || self.kind == JournalEventKind::InDoubt;
        if body_required != self.body.is_some()
            || (operation_required && self.operation_index.is_none())
            || (!evidence_optional && evidence_required != evidence_present)
        {
            return Err(DbError::Internal(format!(
                "schema migration journal row {row_id}: body, operation, or evidence fields are invalid for event kind {:?}",
                self.kind
            )));
        }
        if !operation_allowed
            && (self.operation_index.is_some() || self.operation_identity.is_some())
        {
            return Err(DbError::Internal(format!(
                "schema migration journal row {row_id}: non-operation event contains operation fields"
            )));
        }
        if self.operation_identity.as_deref()
            != self
                .operation_index
                .map(|index| format!("{}:{}:{index}", self.migration.id, self.migration.ordinal))
                .as_deref()
        {
            return Err(DbError::Internal(format!(
                "schema migration journal row {row_id}: operation identity mismatch"
            )));
        }
        if let Some(index) = self.operation_index {
            if self
                .body
                .as_ref()
                .is_some_and(|body| index as usize >= body.operations.len())
            {
                return Err(DbError::Internal(format!(
                    "schema migration journal row {row_id}: operation index exceeds body length"
                )));
            }
        }
        if let Some(body) = &self.body {
            // The canonical checksum is verified at the isolated migration
            // boundary over the operations' pinned dictionaries (field-id
            // wire §11); the envelope here proves only body/metadata identity.
            if body.metadata != self.migration {
                return Err(DbError::Internal(format!(
                    "schema migration journal row {row_id}: body metadata mismatch"
                )));
            }
        }
        if self.actor.trim().is_empty() || self.server_version.trim().is_empty() {
            return Err(DbError::Internal(format!(
                "schema migration journal row {row_id}: actor or server version is empty"
            )));
        }
        Ok(())
    }
}

pub(super) fn event_row(event: &JournalEvent) -> DbResult<crate::types::value::QueryValue> {
    let bytes = local_encode(event)
        .map_err(|error| DbError::Internal(format!("encode schema migration event: {error}")))?;
    let mut row = crate::types::common::new_map();
    row.insert(
        "record_version".into(),
        crate::types::value::QueryValue::Str(JOURNAL_RECORD_VERSION.to_string()),
    );
    row.insert(
        "record_type".into(),
        crate::types::value::QueryValue::Str("event".into()),
    );
    row.insert(
        "record_key".into(),
        crate::types::value::QueryValue::Str(format!(
            "event/{}/{}",
            event.database_identity, event.sequence
        )),
    );
    row.insert(
        "database_identity".into(),
        crate::types::value::QueryValue::Str(event.database_identity.to_string()),
    );
    row.insert(
        "sequence".into(),
        crate::types::value::QueryValue::Str(event.sequence.to_string()),
    );
    row.insert(
        "event_id".into(),
        crate::types::value::QueryValue::Str(event.event_id.clone()),
    );
    row.insert("event".into(), crate::types::value::QueryValue::Bin(bytes));
    Ok(crate::types::value::QueryValue::Map(row))
}

pub(super) fn decode_event_row(
    row_id: &str,
    value: &crate::types::value::QueryValue,
) -> DbResult<JournalEvent> {
    let Some(crate::types::value::QueryValue::Bin(bytes)) = value.get("event") else {
        return Err(DbError::Internal(format!(
            "schema migration journal row {row_id}: missing or non-binary event payload"
        )));
    };
    decode_event(bytes, row_id)
}

fn decode_event(bytes: &[u8], row_id: &str) -> DbResult<JournalEvent> {
    // Local numeric journal bytes (local_decode refuses trailing bytes internally).
    match local_decode::<JournalEvent>(bytes) {
        Ok(event) => {
            event.validate_envelope(row_id)?;
            return Ok(event);
        }
        // A valid numeric envelope followed by trailing bytes is definite
        // corruption: keep the historical diagnostic instead of falling
        // through to the legacy named decoder, which cannot read numeric
        // bytes at all.
        Err(shamir_query_types::wire::codec::StrictIdsError::Decode(
            rmp_serde::decode::Error::Syntax(message),
        )) if message == "trailing bytes after MessagePack value" => {
            return Err(DbError::Internal(format!(
                "schema migration journal row {row_id}: trailing bytes after event payload"
            )));
        }
        // Otherwise fall through to the legacy named decode path.
        Err(_) => {}
    }
    // Legacy named bytes (pre-conversion journal rows).
    let mut decoder = rmp_serde::Deserializer::new(std::io::Cursor::new(bytes));
    let event = JournalEvent::<NamedJournalBody>::deserialize(&mut decoder).map_err(|error| {
        DbError::Internal(format!(
            "schema migration journal row {row_id}: event decode failed: {error}"
        ))
    })?;
    if decoder.position() != bytes.len() as u64 {
        return Err(DbError::Internal(format!(
            "schema migration journal row {row_id}: trailing bytes after event payload"
        )));
    }
    let event: JournalEvent = event.into();
    event.validate_envelope(row_id)?;
    Ok(event)
}
