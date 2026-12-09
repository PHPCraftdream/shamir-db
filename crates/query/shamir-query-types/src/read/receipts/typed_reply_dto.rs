use serde::ser::SerializeMap;
use serde::{Serialize, Serializer};

use crate::admin::types::migration_ops::{
    ExportCancelReceipt, ExportStartReceipt, ExportStatusReceipt,
};
use crate::wire::codec::is_wire_mode;

use super::typed_reply_id::ReplyTypeId;

/// Typed payloads supported at the reply-record slot in this conversion step.
/// Other pinned ids remain declared by [`ReplyTypeId`] but are not accepted.
#[derive(Debug, Clone, PartialEq)]
pub enum TypedReplyDto {
    /// Export-start receipt (reply id 0).
    ExportStartReceipt(ExportStartReceipt),
    /// Export-status receipt (reply id 1).
    ExportStatusReceipt(ExportStatusReceipt),
    /// Export-cancel receipt (reply id 2).
    ExportCancelReceipt(ExportCancelReceipt),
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
        }
    }
}
