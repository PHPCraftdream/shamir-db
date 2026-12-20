//! Which reply carrier an engine-generated admin payload travels in.
//!
//! The carrier is selected by the PRODUCING OPERATION, never by the shape of
//! the value it returns: `list_subscriptions` and `replication_status` emit
//! the identical `{"subscriptions": [row...]}` envelope, and a user row may
//! legitimately carry a field of that name, so any resemblance-based rule
//! would promote data (or another family's payload) into a protocol slot.
//!
//! The complete per-family register — semantic producer, slot, readers,
//! service-owned wrapper keys, and the proposed carrier id for every family
//! that has none yet — lives in
//! `docs/dev-artifacts/reports/2026-12-14-service-payloads.md`. This file is
//! its operating subset: the families the reply-codec wrapper must decide
//! about, and the two families whose allocation is still pending. The export
//! receipts (reply ids 0–2) are produced by the server's logical-export
//! service, not by this executor, so they are not classified here.

use shamir_query_types::admin::types::schema_migration::SchemaMigrationAdminOp;
use shamir_query_types::admin::ListOp;
use shamir_query_types::batch::BatchOp;
use shamir_query_types::read::ReplyTypeId;

/// What the numeric reply-codec wrapper does with one admin op's payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AdminReplyCarrier {
    /// The family owns a pinned typed reply-record id, which its handler
    /// builds; the id is what an expected-slot reader keys on. The reserved
    /// id 3 is never constructed.
    TypedRecord(ReplyTypeId),
    /// A service-owned envelope whose carrier id is NOT registered yet, so
    /// the record stays the embedded Direct row in BOTH codecs — a numeric
    /// request never re-labels it as a slot it has no id for, and a reader
    /// never guesses one from the key name. The allocation candidate and its
    /// proposed id are named in the A3 service-payload table.
    PendingCarrier(&'static str),
    /// No protocol slot: the record is the payload object itself (user rows,
    /// write results and the admin records clients read as row data by name).
    /// This wrapper projects nothing here. Which of these families A1 still
    /// has to give a carrier id is recorded in the allocation table, not
    /// guessed at runtime.
    NoSlot,
}

/// Classify the reply carrier of one admin op.
pub(crate) fn reply_carrier(op: &BatchOp) -> AdminReplyCarrier {
    match op {
        BatchOp::ChangesSince(_) => {
            AdminReplyCarrier::TypedRecord(ReplyTypeId::ChangesSinceResponseDeferred)
        }
        BatchOp::ApplicationSchema(inner) => match inner {
            SchemaMigrationAdminOp::ApplicationSchemaStatus(_) => {
                AdminReplyCarrier::TypedRecord(ReplyTypeId::SchemaMigrationStatusResultDeferred)
            }
            SchemaMigrationAdminOp::ApplicationSchemaPlan(_) => {
                AdminReplyCarrier::TypedRecord(ReplyTypeId::SchemaMigrationPlanResultDeferred)
            }
            SchemaMigrationAdminOp::ApplyApplicationSchemaMigration(_) => {
                AdminReplyCarrier::TypedRecord(ReplyTypeId::SchemaMigrationApplyResultDeferred)
            }
        },
        BatchOp::ReplicationStatus(_) => {
            AdminReplyCarrier::TypedRecord(ReplyTypeId::SeedRepositoryStatusLive)
        }
        BatchOp::ListSubscriptions(_) => {
            AdminReplyCarrier::TypedRecord(ReplyTypeId::ListSubscriptions)
        }
        BatchOp::ListPublications(_) => {
            AdminReplyCarrier::TypedRecord(ReplyTypeId::ListPublications)
        }
        BatchOp::DescribeRepo(_) | BatchOp::AlterRepo(_) => {
            AdminReplyCarrier::TypedRecord(ReplyTypeId::RepoReceipt)
        }
        BatchOp::AccessTree(_) | BatchOp::Chmod(_) | BatchOp::Chown(_) | BatchOp::Chgrp(_) => {
            AdminReplyCarrier::TypedRecord(ReplyTypeId::AccessTree)
        }
        BatchOp::StartBackup(_) | BatchOp::BackupStatus(_) | BatchOp::CancelBackup(_) => {
            AdminReplyCarrier::TypedRecord(ReplyTypeId::BackupReceipt)
        }
        BatchOp::DescribeFunction(_) | BatchOp::ListValidators(_) => {
            AdminReplyCarrier::TypedRecord(ReplyTypeId::FunctionValidatorReceipt)
        }
        BatchOp::GetBufferConfig(_)
        | BatchOp::SetBufferConfig(_)
        | BatchOp::AlterBufferConfig(_) => {
            AdminReplyCarrier::TypedRecord(ReplyTypeId::BufferConfig)
        }
        BatchOp::List(
            ListOp::Users
            | ListOp::Validators
            | ListOp::Functions { .. }
            | ListOp::FunctionFolders { .. },
        ) => AdminReplyCarrier::TypedRecord(ReplyTypeId::ListDirectory),
        _ => AdminReplyCarrier::NoSlot,
    }
}
