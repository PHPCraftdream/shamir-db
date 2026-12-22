//! Ending live sessions: their family and socket, session row, interactive
//! transaction and cursors.

use shamir_connect::common::handle::SessionIdentity;
use shamir_connect::server::admin::UserDirectory as _;
use shamir_connect::server::family::store::SessionFamilyStore;
use shamir_connect::server::session::SessionStore;
use shamir_query_types::wire::DbResponse;

use crate::engine::db_handler::handler::ShamirDbHandler;

/// End one session for a logout or a kick. Its connection stops reading, its
/// subscriptions die with the row, its REST nonces, cursors and open
/// transaction are dropped; a transaction already committing finishes. Returns whether there
/// was anything to end.
pub(super) fn end_session(handler: &ShamirDbHandler, identity: &SessionIdentity) -> bool {
    // The family goes first: a login or reconnect that stores a row afterwards
    // finds the family gone and takes the row back. Its REST session goes
    // with it.
    let family = handler
        .family_store
        .as_deref()
        .is_some_and(|store| store.end_family(identity));
    if let Some(rest) = handler.rest_control.get() {
        rest.cancel_nonces(identity);
    }
    let sid = identity.as_bytes();
    let row = handler
        .session_store
        .as_deref()
        .and_then(|store| store.remove(sid));
    // Marked before the collection below: a request opening a transaction or a
    // cursor concurrently is either collected here or sees the mark.
    if let Some(session) = &row {
        session.mark_ended();
    }
    drop(handler.tx_registry.remove_for_session(sid));
    drop(handler.cursor_registry.remove_all_for_session(sid));
    family || row.is_some()
}

/// Every session of a user: the families, connected or not, and any session
/// row without one.
pub(super) fn sessions_of(handler: &ShamirDbHandler, user_id: &[u8; 16]) -> Vec<SessionIdentity> {
    let mut all = handler
        .family_store
        .as_deref()
        .map(|store| store.family_ids_of_user(user_id))
        .unwrap_or_default();
    if let Some(store) = handler.session_store.as_deref() {
        for sid in store.snapshot_by_user(user_id) {
            let identity = SessionIdentity::from_bytes(sid);
            if !all.contains(&identity) {
                all.push(identity);
            }
        }
    }
    all
}

/// End every live session and session family of one user id.
fn end_user_sessions(handler: &ShamirDbHandler, user_id: &[u8; 16]) {
    end_sessions_of(
        handler.family_store.as_deref(),
        handler.session_store.as_deref(),
        user_id,
    );
}

/// [`end_user_sessions`] over the stores themselves, for blocking jobs.
pub(in crate::engine::db_handler::handlers::guards) fn end_sessions_of(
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
