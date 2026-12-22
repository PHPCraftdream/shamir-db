//! AUTH-KEY-IMPL — key-administration dispatch and session-end helpers.

use std::sync::Arc;

use shamir_connect::server::admin::UserDirectory as _;
use shamir_connect::server::family::store::SessionFamilyStore;
use shamir_connect::server::rotation::ServerIdentityState;
use shamir_connect::server::session::{Session, SessionStore};
use shamir_query_types::wire::{DbRequest, DbResponse};

use super::auth_keys::{
    add_auth_key, begin_enrollment, list_auth_keys, revoke_auth_key, KeyAdminContext,
};
use crate::engine::db_handler::handler::ShamirDbHandler;

/// Assemble the key-administration context for one dispatched request.
fn key_admin_ctx<'a>(handler: &'a ShamirDbHandler, session: &'a Session) -> KeyAdminContext<'a> {
    KeyAdminContext {
        admin: handler.admin.as_ref(),
        session,
        challenges: handler.auth_key_challenges.as_ref(),
        family_store: handler.family_store.as_ref(),
        session_store: handler.session_store.as_ref(),
    }
}

impl ShamirDbHandler {
    /// Give key enrollment the server identity its signatures must name.
    /// Every clone of the handler sees it.
    pub(crate) fn bind_server_identity(&self, identity: Arc<ServerIdentityState>) {
        self.auth_key_challenges.bind_server_identity(identity);
    }
}

/// End every live session and session family of one user id.
pub(in crate::engine::db_handler) fn end_user_sessions(
    handler: &ShamirDbHandler,
    user_id: &[u8; 16],
) {
    end_sessions_of(
        handler.family_store.as_deref(),
        handler.session_store.as_deref(),
        user_id,
    );
}

/// [`end_user_sessions`] over the stores themselves, for blocking jobs.
pub(super) fn end_sessions_of(
    family_store: Option<&SessionFamilyStore>,
    session_store: Option<&SessionStore>,
    user_id: &[u8; 16],
) {
    if let Some(family_store) = family_store {
        family_store.revoke_by_user(user_id);
    }
    if let Some(session_store) = session_store {
        for sid in session_store.snapshot_by_user(user_id) {
            let _ = session_store.remove(&sid);
        }
    }
}

/// End the target user's sessions when an admin op changed the account epoch.
pub(in crate::engine::db_handler) fn end_sessions_if_epoch_changed(
    handler: &ShamirDbHandler,
    username: &str,
    response: &DbResponse,
) {
    match response {
        DbResponse::SuperuserSet { .. } | DbResponse::ReplicatorSet { .. } => {
            if let Some(id) = handler
                .admin
                .as_ref()
                .and_then(|a| a.user_dir.user_id(username))
            {
                end_user_sessions(handler, &id);
            }
        }
        _ => {}
    }
}

/// Dispatch one of the four key-administration requests.
pub(crate) async fn dispatch_key_admin(
    handler: &ShamirDbHandler,
    session: &Session,
    request: DbRequest,
) -> DbResponse {
    match request {
        DbRequest::ListAuthKeys { for_user } => {
            list_auth_keys(key_admin_ctx(handler, session), for_user)
        }
        DbRequest::BeginAuthKeyEnrollment {
            for_user,
            algorithm,
            public_key,
            label,
        } => {
            let _maintenance = handler.maintenance_admission().await;
            begin_enrollment(
                key_admin_ctx(handler, session),
                for_user,
                algorithm,
                public_key,
                label,
            )
        }
        DbRequest::AddAuthKey {
            for_user,
            challenge_id,
            public_key,
            signature,
        } => {
            let maintenance = handler.maintenance_admission().await;
            add_auth_key(
                key_admin_ctx(handler, session),
                maintenance,
                for_user,
                challenge_id,
                public_key,
                signature,
            )
            .await
        }
        DbRequest::RevokeAuthKey { for_user, kid } => {
            let maintenance = handler.maintenance_admission().await;
            revoke_auth_key(key_admin_ctx(handler, session), maintenance, for_user, kid).await
        }
        _ => crate::db_handler::db_error_response("internal_error", "key-admin dispatch"),
    }
}
