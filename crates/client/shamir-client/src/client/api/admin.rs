use zeroize::Zeroizing;

use shamir_query_builder::ddl;
use shamir_query_types::batch::BatchResponse;
use shamir_query_types::read::receipts::{
    BackupReceiptDto, CancelBackupReceipt, StartBackupReceipt, StatusBackupReceipt, TypedReplyDto,
};
use shamir_query_types::read::OpSlot;
use shamir_query_types::wire::{DbRequest, DbResponse};

use crate::client::api::codec::{typed_reply_record, typed_reply_tag};
use crate::client::Client;
use crate::error::ClientError;

impl Client {
    /// Create a SCRAM-authenticatable user. Requires the current
    /// session to be a superuser (server enforces). Returns the
    /// stable 16-byte `user_id`.
    ///
    /// The HMAC confirmation tag required by the server (task #604) is
    /// computed automatically from `self.session_id` — callers don't need
    /// to know about the HMAC plumbing.
    pub async fn create_scram_user(
        &self,
        name: &str,
        password: Zeroizing<String>,
        roles: Vec<String>,
    ) -> Result<Vec<u8>, ClientError> {
        let mut req = DbRequest::CreateScramUser {
            name: name.to_string(),
            password: password.as_str().to_owned().into(),
            roles,
            hmac: None,
        };
        let tag = {
            let key = shamir_connect::common::crypto::derive_session_hmac_key(&self.session_id);
            let canonical =
                shamir_query_types::hmac::canonical_db_request(&req).map_err(|error| {
                    ClientError::Protocol(format!("canonical request failed: {error:?}"))
                })?;
            shamir_query_types::hmac::compute_tag_hex(&key, &canonical)
        };
        if let DbRequest::CreateScramUser { hmac, .. } = &mut req {
            *hmac = Some(tag);
        }
        let result = self.roundtrip(&req).await;
        // Wipe the cleartext password copy placed into the request
        // immediately after the roundtrip, rather than waiting for `req`'s
        // natural end-of-function drop. (The caller's `password` is
        // `Zeroizing` and wipes on its own drop.) `SecretString` already
        // zeroizes its buffer on `Drop` under the `crypto` feature, so
        // dropping `req` here achieves the same "wipe ASAP" intent that the
        // old manual `password.zeroize()` field-reach used to.
        drop(req);
        match result? {
            DbResponse::UserCreated { user_id, .. } => Ok(user_id),
            other => Err(ClientError::Protocol(format!(
                "expected UserCreated, got {other:?}"
            ))),
        }
    }

    /// Grant or revoke the `replicator` role on an existing SCRAM user
    /// (task #921). The `replicator` pseudo-role is reserved — it cannot be
    /// attached through [`create_scram_user`]'s generic `roles` array; the
    /// server explicitly rejects it there and requires this dedicated
    /// [`DbRequest::SetReplicator`] wire op instead (mirrors
    /// `SetSuperuser`'s shape and unconditional-HMAC gate exactly).
    ///
    /// Requires the current session to belong to a superuser (server enforces,
    /// checked before the HMAC gate). The confirmation tag is computed from
    /// `self.session_id` — callers don't need to know about the HMAC plumbing.
    pub async fn set_replicator(&self, user: &str, on: bool) -> Result<(), ClientError> {
        let mut req = DbRequest::SetReplicator {
            user: user.to_string(),
            on,
            hmac: None,
        };
        let tag = {
            let key = shamir_connect::common::crypto::derive_session_hmac_key(&self.session_id);
            let canonical =
                shamir_query_types::hmac::canonical_db_request(&req).map_err(|error| {
                    ClientError::Protocol(format!("canonical request failed: {error:?}"))
                })?;
            shamir_query_types::hmac::compute_tag_hex(&key, &canonical)
        };
        if let DbRequest::SetReplicator { hmac, .. } = &mut req {
            *hmac = Some(tag);
        }
        match self.roundtrip(&req).await? {
            DbResponse::ReplicatorSet { .. } => Ok(()),
            other => Err(ClientError::Protocol(format!(
                "expected ReplicatorSet, got {other:?}"
            ))),
        }
    }
}

impl Client {
    /// Read-only operator status observation (admin-shell PR3, P1).
    ///
    /// Named `operator_status`: `Client::status` is already taken by the
    /// schema-migration status read (`receipts/schema_migration/status.rs`)
    /// and two inherent impls cannot repeat a method name.
    ///
    /// The snapshot carries what the server observed at boot plus live
    /// telemetry; the replication gap is a merged, non-authoritative
    /// aggregate (`gap_versions_merged`) and the per-repository age is
    /// always `unknown`.
    pub async fn operator_status(
        &self,
    ) -> Result<shamir_query_types::wire::db_message::OperatorStatus, ClientError> {
        let req = shamir_query_builder::wire::admin::status();
        match self.roundtrip(&req).await? {
            DbResponse::Status { status } => Ok(status),
            _ => Err(ClientError::Protocol("expected Status response".into())),
        }
    }
}

impl Client {
    /// Start a node-local online backup (reply id 27, op-kind 0). `to` is
    /// the backup destination path; the server remains authoritative for
    /// authorization and path validation.
    pub async fn start_backup(
        &self,
        db: &str,
        to: &str,
    ) -> Result<StartBackupReceipt, ClientError> {
        let (response, slot) = self
            .execute_single_typed_op(db, "start_backup", ddl::start_backup(to))
            .await?;
        match decode_backup_receipt(&response, slot, "start_backup")? {
            BackupReceiptDto::Start(receipt) => Ok(receipt),
            other => Err(ClientError::Protocol(format!(
                "start_backup: expected Start receipt (op-kind 0), got {}",
                backup_receipt_kind(&other)
            ))),
        }
    }

    /// Snapshot the running or last finished backup run (reply id 27,
    /// op-kind 1).
    pub async fn backup_status(&self, db: &str) -> Result<StatusBackupReceipt, ClientError> {
        let (response, slot) = self
            .execute_single_typed_op(db, "backup_status", ddl::backup_status())
            .await?;
        match decode_backup_receipt(&response, slot, "backup_status")? {
            BackupReceiptDto::Status(receipt) => Ok(*receipt),
            other => Err(ClientError::Protocol(format!(
                "backup_status: expected Status receipt (op-kind 1), got {}",
                backup_receipt_kind(&other)
            ))),
        }
    }

    /// Request cancellation of the running backup (reply id 27, op-kind 2).
    pub async fn cancel_backup(&self, db: &str) -> Result<CancelBackupReceipt, ClientError> {
        let (response, slot) = self
            .execute_single_typed_op(db, "cancel_backup", ddl::cancel_backup())
            .await?;
        match decode_backup_receipt(&response, slot, "cancel_backup")? {
            BackupReceiptDto::Cancel(receipt) => Ok(receipt),
            other => Err(ClientError::Protocol(format!(
                "cancel_backup: expected Cancel receipt (op-kind 2), got {}",
                backup_receipt_kind(&other)
            ))),
        }
    }
}

/// Decode the reply id 27 typed record at `slot`.
fn decode_backup_receipt(
    response: &BatchResponse,
    slot: OpSlot,
    alias: &str,
) -> Result<BackupReceiptDto, ClientError> {
    match typed_reply_record(response, slot, alias)? {
        TypedReplyDto::BackupReceipt(receipt) => Ok(receipt.clone()),
        other => Err(ClientError::Protocol(format!(
            "{alias}: expected reply record 27 (BackupReceipt), got typed reply {}",
            typed_reply_tag(other)
        ))),
    }
}

/// Name the backup op-kind that arrived (diagnostics for refusals).
fn backup_receipt_kind(receipt: &BackupReceiptDto) -> &'static str {
    match receipt {
        BackupReceiptDto::Start(_) => "Start (op-kind 0)",
        BackupReceiptDto::Status(_) => "Status (op-kind 1)",
        BackupReceiptDto::Cancel(_) => "Cancel (op-kind 2)",
    }
}
