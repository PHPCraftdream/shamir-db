//! Shell session client handle over one verified SCRAM connection.

use shamir_client::{Client, ClientError};
use shamir_query_types::admin::activity::{
    ActivityPage, CancelOutcome, ListActivityReq, RequestExecId,
};
use shamir_query_types::admin::ResourceRef;
use shamir_query_types::batch::{BatchRequest, BatchResponse};

use super::scram::request_error;
use crate::shell::output::ShellError;

/// Shell-only dispatch handle; the parser gates commands before a request
/// reaches this client.
pub(in crate::shell) struct SessionClient {
    client: Client,
}

impl SessionClient {
    pub(in crate::shell) fn new(client: Client) -> Self {
        Self { client }
    }

    /// Post-projection output hook. A SCRAM session holds no bearer
    /// credential that a catalogue reply could reflect, so nothing is checked.
    pub(in crate::shell) fn check_catalogue_output(
        &self,
        _projected: &serde_json::Value,
    ) -> Result<(), ShellError> {
        Ok(())
    }

    /// cancel-safe: NO — a cancelled Ping may remain in flight; do not retry.
    pub(in crate::shell) async fn ping(&self) -> Result<(), ClientError> {
        self.client.ping().await
    }

    /// cancel-safe: NO — a cancelled command may remain in flight; do not retry.
    pub(in crate::shell) async fn execute(
        &self,
        db: &str,
        batch: BatchRequest,
    ) -> Result<BatchResponse, ClientError> {
        self.client.execute(db, batch).await
    }

    /// Execute and de-intern id-keyed rows through the cached repo dictionary
    /// (tag-22 `Full` maps become name-keyed `Direct` rows). Call
    /// [`Self::dump_repo`] first for the target repo.
    pub(in crate::shell) async fn execute_deinterned(
        &self,
        db: &str,
        batch: BatchRequest,
    ) -> Result<BatchResponse, ClientError> {
        self.client.execute_with_touch(db, batch).await
    }

    /// Populate the client's per-repo dictionary cache (op 60 dump).
    pub(in crate::shell) async fn dump_repo(&self, db: &str, repo: &str) -> Result<(), ShellError> {
        self.client.dump_repo(db, repo).await.map_err(request_error)
    }

    /// Resolve one interned field id to its spelling from the cached
    /// dictionary.
    pub(in crate::shell) fn field_name(&self, db: &str, repo: &str, id: u64) -> Option<String> {
        self.client.field_name(db, repo, id)
    }

    /// Read-only operator status observation (admin-shell PR3, P1; design
    /// §4.2). cancel-safe: NO — a cancelled request may remain in flight.
    pub(in crate::shell) async fn status(
        &self,
    ) -> Result<shamir_query_types::wire::db_message::OperatorStatus, ShellError> {
        self.client.operator_status().await.map_err(request_error)
    }

    /// Typed exact-key point read (admin-shell PR3, P2; design §4.4).
    /// Not a cursor: no cursor is created or consumed. cancel-safe: NO — a
    /// cancelled request may remain in flight.
    pub(in crate::shell) async fn get_record(
        &self,
        db: &str,
        repo: &str,
        table: &str,
        key: shamir_types::types::record_id::RecordId,
        incarnation: [u8; 16],
    ) -> Result<shamir_query_types::read::QueryRecord, ShellError> {
        self.client
            .get_record(db, repo, table, key, incarnation)
            .await
            .map_err(request_error)
    }

    /// Operator activity view (admin-shell PR4; design §4.5).
    /// cancel-safe: NO — a cancelled request may remain in flight.
    pub(in crate::shell) async fn list_activity(
        &self,
        db: &str,
        request: ListActivityReq,
    ) -> Result<ActivityPage, ShellError> {
        self.client
            .list_activity(db, request)
            .await
            .map_err(request_error)
    }

    /// Cooperative cancellation of one request execution (admin-shell PR4;
    /// design §4.5). cancel-safe: NO — a cancelled request may remain in flight.
    pub(in crate::shell) async fn cancel_request(
        &self,
        db: &str,
        id: RequestExecId,
    ) -> Result<CancelOutcome, ShellError> {
        self.client
            .cancel_request(db, id)
            .await
            .map_err(request_error)
    }

    pub(in crate::shell) async fn start_export(
        &self,
        db: &str,
        op: shamir_query_builder::ddl::migration::StartExport,
    ) -> Result<shamir_client::ExportStartReceipt, ShellError> {
        self.client
            .start_export(db, op)
            .await
            .map_err(request_error)
    }

    pub(in crate::shell) async fn export_status(
        &self,
        db: &str,
    ) -> Result<shamir_client::ExportStatusReceipt, ShellError> {
        self.client.export_status(db).await.map_err(request_error)
    }

    pub(in crate::shell) async fn cancel_export(
        &self,
        db: &str,
    ) -> Result<shamir_client::ExportCancelReceipt, ShellError> {
        self.client.cancel_export(db).await.map_err(request_error)
    }

    /// Change mode bits on a securable resource (admin-shell R5 PR4; design
    /// §4.3). cancel-safe: NO — a cancelled request may remain in flight.
    pub(in crate::shell) async fn chmod(
        &self,
        db: &str,
        resource: ResourceRef,
        mode: u16,
    ) -> Result<shamir_client::ChmodAckReceipt, ShellError> {
        self.client
            .chmod(db, resource, mode)
            .await
            .map_err(request_error)
    }

    /// Change owner on one securable resource (admin-shell R5 PR4; design
    /// §4.3). cancel-safe: NO — a cancelled request may remain in flight.
    pub(in crate::shell) async fn chown(
        &self,
        db: &str,
        resource: ResourceRef,
        owner: u64,
    ) -> Result<shamir_client::ChownAckReceipt, ShellError> {
        self.client
            .chown(db, resource, owner)
            .await
            .map_err(request_error)
    }

    /// Change or clear the group of one securable resource (admin-shell R5
    /// PR4; design §4.3). cancel-safe: NO — a cancelled request may remain in flight.
    pub(in crate::shell) async fn chgrp(
        &self,
        db: &str,
        resource: ResourceRef,
        group: Option<u64>,
    ) -> Result<shamir_client::ChgrpAckReceipt, ShellError> {
        self.client
            .chgrp(db, resource, group)
            .await
            .map_err(request_error)
    }
}
