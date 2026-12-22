//! Connection session state, directory rechecks and strict sequence gate.

use shamir_connect::common::handle::{SessionHandle, SessionIdentity};
use shamir_connect::common::proof_envelope::ProofRequestView;
use shamir_connect::common::transcript::SessionBindingProfile;
use shamir_connect::server::family::snapshot::FamilyGenerationSnapshot;
use shamir_connect::server::lockout::Subnet;
use shamir_connect::server::Sid;
use shamir_query_types::auth::auth_key::AuthKeyAlgorithm;

use crate::connection::handshake::{audit_emit, prefix_8, HandshakeError};
use crate::connection::ConnectionContext;
use crate::user_directory::UserDirectoryState;

/// Per-connection authenticated session established by a handshake flow.
///
/// Carries the session-family handle and connection nonce the request loop
/// uses to bind, admit and sequence incoming request frames.
#[derive(Clone)]
pub struct ConnectionSession {
    /// Session family handle admitted by the family store.
    pub(crate) handle: SessionHandle,
    /// Connection nonce every request frame must echo.
    pub(crate) connection_nonce: [u8; 32],
}

impl ConnectionSession {
    /// Bind a session-family handle to the connection nonce its frames must echo.
    pub fn new(handle: SessionHandle, connection_nonce: [u8; 32]) -> Self {
        Self {
            handle,
            connection_nonce,
        }
    }
}

/// Derive the session binding profile for a connection from the listener
/// context and the TLS exporter.
pub(crate) fn binding_profile(
    ctx: &ConnectionContext,
    exporter: [u8; 32],
) -> SessionBindingProfile {
    SessionBindingProfile::new(
        ctx.session.listener_profile.clone(),
        ctx.transport_kind,
        ctx.binding_mode,
        exporter,
    )
}

/// Keep the family store and the session store in step after a capped
/// admission: a session evicted by one of them is dropped from the other.
/// Returns every evicted session id.
pub(crate) fn drop_evicted(
    ctx: &ConnectionContext,
    families: &[SessionIdentity],
    sessions: &[Sid],
) -> Vec<Sid> {
    let mut all: Vec<Sid> = sessions.to_vec();
    for sid in sessions {
        ctx.session
            .family_store
            .revoke_family(&SessionIdentity::from_bytes(*sid));
    }
    for identity in families {
        if ctx.session_store.remove(identity.as_bytes()).is_some() {
            all.push(*identity.as_bytes());
        }
    }
    all
}

/// A logout or kick may end a family while its login or reconnect is still
/// storing the session row. Call right after the row is stored: `false` means
/// the family is gone and the row has been removed again.
pub(crate) fn row_has_live_family(
    ctx: &ConnectionContext,
    handle: &SessionHandle,
    identity: &SessionIdentity,
) -> bool {
    if ctx
        .session
        .family_store
        .snapshot_for_handle(handle)
        .is_some()
    {
        return true;
    }
    ctx.session_store.remove(identity.as_bytes());
    false
}

/// Audit the outcome of a login that has no password step. `method` is the
/// audit result label; transport and decode errors are not login attempts.
/// `user` names the account a failed attempt claimed.
pub(crate) fn audit_login(
    ctx: &ConnectionContext,
    subnet: Subnet,
    method: &str,
    user: &str,
    outcome: &Result<ConnectionSession, HandshakeError>,
) {
    match outcome {
        Ok(session) => {
            let Some(snapshot) = ctx
                .session
                .family_store
                .snapshot_for_handle(&session.handle)
            else {
                return;
            };
            let state = ctx.user_dir.state_by_user_id(&snapshot.user_id);
            audit_emit(
                ctx,
                "auth_success",
                state.as_ref().map_or(user, |state| state.username.as_str()),
                subnet,
                Some(&prefix_8(snapshot.internal_identity.as_bytes())),
                method,
            );
        }
        Err(
            HandshakeError::BadProof { .. }
            | HandshakeError::Admission
            | HandshakeError::UnknownUser,
        ) => audit_emit(ctx, "auth_failed", user, subnet, None, method),
        Err(_) => {}
    }
}

/// Audit sessions evicted by a capped admission (idle LRU, spec §7.4).
pub(crate) fn audit_evicted(ctx: &ConnectionContext, subnet: Subnet, user: &str, evicted: &[Sid]) {
    for sid in evicted {
        audit_emit(
            ctx,
            "session_evicted",
            user,
            subnet,
            Some(&prefix_8(sid)),
            "max_sessions_lru",
        );
    }
}

/// Recheck a family snapshot against the live user directory.
///
/// Returns the authoritative directory state when the user exists, is
/// enabled, is unquarantined, carries a matching credential epoch and —
/// for key-family snapshots — holds an active Ed25519 key credential.
/// `None` means the session must be revoked.
pub(crate) fn check_family_admission(
    ctx: &ConnectionContext,
    snapshot: &FamilyGenerationSnapshot,
) -> Option<UserDirectoryState> {
    let state = ctx.user_dir.state_by_user_id(&snapshot.user_id)?;
    if state.disabled || state.credentials_quarantined {
        return None;
    }
    if state.credential_epoch != snapshot.credential_epoch {
        return None;
    }
    if snapshot.credential_id.is_empty() {
        // Password (SCRAM) family: password login must not be disabled.
        if state.password_login_disabled {
            return None;
        }
        return Some(state);
    }
    // Key family: the named key credential must be active, on the current
    // epoch, and Ed25519.
    let record = ctx
        .user_dir
        .lookup_auth_key(&snapshot.user_id, &snapshot.credential_id)
        .ok()??;
    if !(record.is_active()
        && record.credential_version == state.credential_epoch
        && record.algorithm == AuthKeyAlgorithm::Ed25519)
    {
        return None;
    }
    Some(state)
}

/// Strict per-connection request sequence gate.
///
/// Rejects frames from a different connection nonce, replayed or
/// reordered sequences, and exhausts after `u64::MAX` requests.
pub(crate) struct RequestSequence {
    connection_nonce: [u8; 32],
    next: Option<u64>,
}

impl RequestSequence {
    /// Start a fresh sequence gated on `connection_nonce`.
    pub(crate) fn new(connection_nonce: [u8; 32]) -> Self {
        Self {
            connection_nonce,
            next: Some(0),
        }
    }

    /// Accept the next frame iff the nonce matches and `sequence` is the
    /// exact expected value (duplicate/replay and gap both rejected).
    pub(crate) fn accept(&mut self, connection_nonce: &[u8; 32], sequence: u64) -> Result<(), ()> {
        if connection_nonce != &self.connection_nonce {
            return Err(());
        }
        let expected = self.next.ok_or(())?;
        if sequence != expected {
            return Err(());
        }
        self.next = sequence.checked_add(1);
        Ok(())
    }

    /// Test-only constructor pinning the internal counter.
    #[cfg(test)]
    pub(crate) fn with_next(connection_nonce: [u8; 32], next: Option<u64>) -> Self {
        Self {
            connection_nonce,
            next,
        }
    }
}

/// Validate one request frame against the session and family snapshot.
///
/// Binds the frame's envelope to the connection nonce, session handle
/// digest, generation and generation nonce, then verifies the envelope
/// proof (ClientToServer direction).
pub(crate) fn validate_request_frame(
    session: &ConnectionSession,
    snapshot: &FamilyGenerationSnapshot,
    frame: &ProofRequestView<'_>,
) -> Result<(), ()> {
    let envelope = frame.header();
    if envelope.connection_nonce != session.connection_nonce {
        return Err(());
    }
    if envelope.connection_nonce != *snapshot.connection_nonce.as_bytes() {
        return Err(());
    }
    if envelope.handle_digest != snapshot.handle_digest {
        return Err(());
    }
    if envelope.generation != snapshot.generation.as_u64() {
        return Err(());
    }
    if envelope.generation_nonce != *snapshot.generation_nonce.as_bytes() {
        return Err(());
    }
    if !frame.verify(&snapshot.holder) {
        return Err(());
    }
    Ok(())
}
