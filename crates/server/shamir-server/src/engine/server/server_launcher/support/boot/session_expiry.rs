//! What the server holds for a session outside the family store is dropped
//! when the family expires.

use std::sync::Arc;

use shamir_connect::server::family::store::SessionFamilyStore;
use shamir_connect::server::rest_nonce::store::RestNonceStore;
use shamir_connect::server::session::SessionStore;

use crate::cursor_registry::CursorRegistry;
use crate::tx_registry::TxRegistry;

/// Hook `families` up to the session row, REST nonces, interactive
/// transaction and cursors. The references are weak: the hook keeps no store
/// alive.
pub(super) fn drop_state_of_expired_sessions(
    families: &SessionFamilyStore,
    sessions: &Arc<SessionStore>,
    rest_nonces: &Arc<RestNonceStore>,
    transactions: &Arc<TxRegistry>,
    cursors: &Arc<CursorRegistry>,
) {
    let sessions = Arc::downgrade(sessions);
    let rest_nonces = Arc::downgrade(rest_nonces);
    let transactions = Arc::downgrade(transactions);
    let cursors = Arc::downgrade(cursors);
    families.set_expiry_hook(move |identity| {
        if let Some(nonces) = rest_nonces.upgrade() {
            nonces.cancel_family(identity);
        }
        let sid = identity.as_bytes();
        // Marked before the collection below: a request opening a transaction
        // or a cursor concurrently is either collected or sees the mark.
        if let Some(row) = sessions.upgrade().and_then(|store| store.remove(sid)) {
            row.mark_ended();
        }
        if let Some(transactions) = transactions.upgrade() {
            drop(transactions.remove_for_session(sid));
        }
        if let Some(cursors) = cursors.upgrade() {
            drop(cursors.remove_all_for_session(sid));
        }
    });
}
