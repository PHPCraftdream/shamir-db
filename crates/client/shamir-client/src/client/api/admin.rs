use zeroize::Zeroizing;

use shamir_query_types::wire::{DbRequest, DbResponse};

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
    /// Change mode bits on a securable resource (admin-shell R5 PR4).
    /// SCRAM sessions only; the request is signed with the session HMAC key
    /// for `db`, and the server remains authoritative (superuser + `Manage`
    /// on the target + tag verification). The tag is never returned or logged.
    pub async fn chmod(
        &self,
        db: &str,
        resource: shamir_query_types::admin::ResourceRef,
        mode: u16,
    ) -> Result<shamir_query_types::batch::BatchResponse, ClientError> {
        let key = shamir_connect::common::crypto::derive_session_hmac_key(&self.session_id);
        let op = shamir_query_builder::ddl::chmod(resource, mode)
            .sign(&key, db)
            .map_err(|_| ClientError::Protocol("chmod signing failed".into()))?;
        let mut batch = shamir_query_builder::batch::Batch::new();
        batch.op("chmod", op);
        let batch = batch
            .try_build()
            .map_err(crate::error::client_batch_error)?;
        self.execute(db, batch).await
    }

    /// Change owner on a securable resource (admin-shell R5 PR4); see
    /// [`Self::chmod`] for the signing and authorization contract.
    pub async fn chown(
        &self,
        db: &str,
        resource: shamir_query_types::admin::ResourceRef,
        owner: u64,
    ) -> Result<shamir_query_types::batch::BatchResponse, ClientError> {
        let key = shamir_connect::common::crypto::derive_session_hmac_key(&self.session_id);
        let op = shamir_query_builder::ddl::chown(resource, owner)
            .sign(&key, db)
            .map_err(|_| ClientError::Protocol("chown signing failed".into()))?;
        let mut batch = shamir_query_builder::batch::Batch::new();
        batch.op("chown", op);
        let batch = batch
            .try_build()
            .map_err(crate::error::client_batch_error)?;
        self.execute(db, batch).await
    }

    /// Change group on a securable resource, or clear it with `None`
    /// (admin-shell R5 PR4); see [`Self::chmod`] for the signing and
    /// authorization contract.
    pub async fn chgrp(
        &self,
        db: &str,
        resource: shamir_query_types::admin::ResourceRef,
        group: Option<u64>,
    ) -> Result<shamir_query_types::batch::BatchResponse, ClientError> {
        let key = shamir_connect::common::crypto::derive_session_hmac_key(&self.session_id);
        let op = shamir_query_builder::ddl::chgrp(resource, group)
            .sign(&key, db)
            .map_err(|_| ClientError::Protocol("chgrp signing failed".into()))?;
        let mut batch = shamir_query_builder::batch::Batch::new();
        batch.op("chgrp", op);
        let batch = batch
            .try_build()
            .map_err(crate::error::client_batch_error)?;
        self.execute(db, batch).await
    }
}
