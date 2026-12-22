//! REST dispatch of numeric requests over the shared `RequestHandler`,
//! with the TCP-only operation surface refused before execution.

use std::sync::Arc;

use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_connect::server::conn_services::ConnectionServices;
use shamir_connect::server::dispatch::RequestHandler;
use shamir_connect::server::session::{Session, SessionPermissions};
use shamir_query_types::batch::{BatchOp, BatchTreeVisitor};
use shamir_query_types::wire::DbRequest;
use shamir_transport_http::{
    RestDispatchError, RestDispatchFuture, RestDispatcher, RestUnsupportedOperation,
    VerifiedRestSession,
};

use crate::user_directory::FjallUserDirectory;

/// Dispatches authenticated numeric request bodies to the wire handler.
pub(in crate::engine::server::server_launcher) struct RestDispatcherImpl {
    handler: Arc<dyn RequestHandler>,
    user_dir: Arc<FjallUserDirectory>,
}

impl RestDispatcherImpl {
    /// Build a dispatcher over the shared wire handler and user directory.
    pub(in crate::engine::server::server_launcher) fn new(
        handler: Arc<dyn RequestHandler>,
        user_dir: Arc<FjallUserDirectory>,
    ) -> Self {
        Self { handler, user_dir }
    }
}

/// The TCP-only operation (if any) requested by `request`.
///
/// Batch payloads are walked so nested subscribe/replication/tx/cursor ops
/// are refused before the batch reaches the engine.
fn unsupported_operation(request: &DbRequest) -> Option<RestUnsupportedOperation> {
    match request {
        DbRequest::TxBegin { .. }
        | DbRequest::TxExecute { .. }
        | DbRequest::TxCommit { .. }
        | DbRequest::TxRollback { .. } => Some(RestUnsupportedOperation::Transaction),
        DbRequest::CreateCursor { .. }
        | DbRequest::FetchNext { .. }
        | DbRequest::CancelCursor { .. } => Some(RestUnsupportedOperation::Cursor),
        DbRequest::Repl(_) => Some(RestUnsupportedOperation::Replication),
        DbRequest::ListAuthKeys { .. }
        | DbRequest::BeginAuthKeyEnrollment { .. }
        | DbRequest::AddAuthKey { .. }
        | DbRequest::RevokeAuthKey { .. }
        | DbRequest::CreateScramUser { .. }
        | DbRequest::SetSuperuser { .. }
        | DbRequest::SetReplicator { .. }
        | DbRequest::ChangePasswordChallenge { .. }
        | DbRequest::ChangePasswordVerify(_)
        | DbRequest::Logout { .. }
        | DbRequest::KickSessions { .. } => {
            Some(RestUnsupportedOperation::CredentialAdministration)
        }
        DbRequest::Execute { batch, .. } => {
            for visit in BatchTreeVisitor::new(&batch.queries) {
                let unsupported = match visit.entry.op {
                    BatchOp::Subscribe(_) | BatchOp::Unsubscribe(_) => {
                        Some(RestUnsupportedOperation::Subscription)
                    }
                    BatchOp::CreateReplicationProfile(_)
                    | BatchOp::DropReplicationProfile(_)
                    | BatchOp::CreatePublication(_)
                    | BatchOp::DropPublication(_)
                    | BatchOp::CreateSubscription(_)
                    | BatchOp::DropSubscription(_)
                    | BatchOp::AlterSubscription(_)
                    | BatchOp::ListPublications(_)
                    | BatchOp::ListSubscriptions(_)
                    | BatchOp::ReplicationStatus(_) => Some(RestUnsupportedOperation::Replication),
                    BatchOp::CancelTx(_) => Some(RestUnsupportedOperation::Transaction),
                    BatchOp::CancelCursorAdmin(_) => Some(RestUnsupportedOperation::Cursor),
                    _ => None,
                };
                if unsupported.is_some() {
                    return unsupported;
                }
            }
            None
        }
        _ => None,
    }
}

impl RestDispatcher for RestDispatcherImpl {
    fn dispatch<'a>(
        &'a self,
        session: &'a VerifiedRestSession,
        request_id: u32,
        body: &'a [u8],
    ) -> RestDispatchFuture<'a> {
        Box::pin(async move {
            let decoded = shamir_query_types::wire::preflight::decode_db_request(body)
                .map_err(|_| RestDispatchError::InvalidRequest)?;
            if let Some(unsupported) = unsupported_operation(&decoded.request) {
                return Err(RestDispatchError::Unsupported(unsupported));
            }
            let state = self
                .user_dir
                .state_by_user_id(&session.user_id)
                .ok_or(RestDispatchError::Internal)?;
            if state.disabled || state.credentials_quarantined {
                return Err(RestDispatchError::Internal);
            }
            let now_ns = shamir_connect::common::time::UnixNanos::try_now()
                .map_err(|_| RestDispatchError::Internal)?
                .0;
            let permissions =
                SessionPermissions::new(state.superuser, state.replicator, state.roles);
            let mut sess = Session::new(
                session.user_id,
                state.username.clone(),
                permissions,
                TransportKind::Tcp,
                BindingMode::TlsExporter,
                [0u8; 32],
                now_ns,
            );
            sess.session_id = *session.internal_identity.as_bytes();
            let conn = ConnectionServices::without_push(0);
            match self
                .handler
                .handle_with_request_id(&sess, body, &conn, Some(request_id))
                .await
            {
                Ok(bytes) => Ok(bytes),
                Err(_) => Err(RestDispatchError::Internal),
            }
        })
    }
}
