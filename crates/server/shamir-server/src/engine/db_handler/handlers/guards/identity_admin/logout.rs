//! `Logout`: the caller ends its own session.

use shamir_connect::common::handle::SessionIdentity;
use shamir_connect::server::session::Session;
use shamir_query_types::wire::{DbResponse, SessionsEnded};

use super::session_end::{end_session, sessions_of};
use crate::engine::db_handler::handler::ShamirDbHandler;
use crate::engine::db_handler::repo_audit::enqueue_session_end_audit;

/// End the caller's session, and with `other_sessions` every other session of
/// the same user. The reply still reaches the caller: its connection closes
/// only after the admitted requests have answered.
pub(super) fn logout(
    handler: &ShamirDbHandler,
    session: &Session,
    other_sessions: bool,
) -> DbResponse {
    let own = SessionIdentity::from_bytes(session.session_id);
    let mut count = 0;
    if other_sessions {
        for identity in sessions_of(handler, &session.user_id) {
            if identity != own && end_session(handler, &identity) {
                count += 1;
            }
        }
    }
    session.mark_ended();
    if end_session(handler, &own) {
        count += 1;
    }
    if let Some(audit) = &handler.audit {
        drop(enqueue_session_end_audit(
            &handler.cancel_refusal_audit,
            audit,
            session,
            "logout",
            &session.username,
            None,
            count,
        ));
    }
    DbResponse::SessionsEnded(SessionsEnded { count })
}
