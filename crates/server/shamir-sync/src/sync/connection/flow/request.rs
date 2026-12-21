//! Connection session state, directory rechecks and strict sequence gate.

use shamir_connect::common::handle::SessionHandle;
use shamir_connect::common::proof_envelope::ProofRequestFrame;
use shamir_connect::common::transcript::SessionBindingProfile;
use shamir_connect::server::family::snapshot::FamilyGenerationSnapshot;
use shamir_query_types::auth::auth_key::AuthKeyAlgorithm;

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
    frame: &ProofRequestFrame,
) -> Result<(), ()> {
    let envelope = frame.envelope();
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
