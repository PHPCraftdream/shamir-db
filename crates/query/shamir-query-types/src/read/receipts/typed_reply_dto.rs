use serde::ser::SerializeMap;
use serde::{Serialize, Serializer};

use crate::admin::types::changes_since_response::ChangesSinceResponse;
use crate::admin::types::migration_ops::{
    ExportCancelReceipt, ExportStartReceipt, ExportStatusReceipt,
};
use crate::admin::types::repl_ops::SeedSubscriptionLiveStatus;
use crate::admin::types::schema_migration::protocol::{
    SchemaMigrationApplyResult, SchemaMigrationPlanResult, SchemaMigrationStatusResult,
};
use crate::wire::codec::is_wire_mode;

use super::typed_reply_id::ReplyTypeId;

/// Typed payloads supported at the reply-record slot. IDs 0–2 and 4–8 are
/// live; ID 3 is reserved and refused on every path.
#[derive(Debug, Clone, PartialEq)]
pub enum TypedReplyDto {
    /// Export-start receipt (reply id 0).
    ExportStartReceipt(ExportStartReceipt),
    /// Export-status receipt (reply id 1).
    ExportStatusReceipt(ExportStatusReceipt),
    /// Export-cancel receipt (reply id 2).
    ExportCancelReceipt(ExportCancelReceipt),
    /// Changes-since response (reply id 4).
    ChangesSinceResponse(ChangesSinceResponse),
    /// Schema-migration apply result (reply id 5).
    SchemaMigrationApplyResult(SchemaMigrationApplyResult),
    /// Schema-migration plan result (reply id 6).
    SchemaMigrationPlanResult(SchemaMigrationPlanResult),
    /// Schema-migration status result (reply id 7).
    SchemaMigrationStatusResult(SchemaMigrationStatusResult),
    /// Real replication status (reply id 8).
    SeedRepositoryStatusLive(SeedSubscriptionLiveStatus),
}

impl Serialize for TypedReplyDto {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if is_wire_mode() {
            let mut map = serializer.serialize_map(Some(1))?;
            map.serialize_entry(&self.reply_type_id().id(), &TypedReplyPayload(self))?;
            map.end()
        } else {
            self.serialize_payload(serializer)
        }
    }
}

struct TypedReplyPayload<'a>(&'a TypedReplyDto);

impl Serialize for TypedReplyPayload<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.serialize_payload(serializer)
    }
}

impl TypedReplyDto {
    pub(crate) fn reply_type_id(&self) -> ReplyTypeId {
        match self {
            TypedReplyDto::ExportStartReceipt(_) => ReplyTypeId::ExportStartReceipt,
            TypedReplyDto::ExportStatusReceipt(_) => ReplyTypeId::ExportStatusReceipt,
            TypedReplyDto::ExportCancelReceipt(_) => ReplyTypeId::ExportCancelReceipt,
            TypedReplyDto::ChangesSinceResponse(_) => ReplyTypeId::ChangesSinceResponseDeferred,
            TypedReplyDto::SchemaMigrationApplyResult(_) => {
                ReplyTypeId::SchemaMigrationApplyResultDeferred
            }
            TypedReplyDto::SchemaMigrationPlanResult(_) => {
                ReplyTypeId::SchemaMigrationPlanResultDeferred
            }
            TypedReplyDto::SchemaMigrationStatusResult(_) => {
                ReplyTypeId::SchemaMigrationStatusResultDeferred
            }
            TypedReplyDto::SeedRepositoryStatusLive(_) => ReplyTypeId::SeedRepositoryStatusLive,
        }
    }

    pub(crate) fn serialize_payload<S: Serializer>(
        &self,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        match self {
            TypedReplyDto::ExportStartReceipt(value) => value.serialize(serializer),
            TypedReplyDto::ExportStatusReceipt(value) => value.serialize(serializer),
            TypedReplyDto::ExportCancelReceipt(value) => value.serialize(serializer),
            TypedReplyDto::ChangesSinceResponse(value) => value.serialize(serializer),
            TypedReplyDto::SchemaMigrationApplyResult(value) => value.serialize(serializer),
            TypedReplyDto::SchemaMigrationPlanResult(value) => value.serialize(serializer),
            TypedReplyDto::SchemaMigrationStatusResult(value) => value.serialize(serializer),
            TypedReplyDto::SeedRepositoryStatusLive(value) => value.serialize(serializer),
        }
    }
}
