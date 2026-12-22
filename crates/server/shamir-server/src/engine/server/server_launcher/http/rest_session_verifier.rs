//! REST session verification over the shared session-family store, the
//! one-use nonce store and the live user directory.

use std::sync::Arc;

use shamir_connect::server::family::store::SessionFamilyStore;
use shamir_connect::server::rest_nonce::store::{RestNonceError, RestNonceStore};
use shamir_connect::server::rest_nonce::transcript::{
    build_rest_request_proof_transcript, RestRequestProofFields,
};
use shamir_query_types::auth::auth_key::AuthKeyAlgorithm;
use shamir_transport_http::{
    RestRequestPresentation, RestSessionVerifier, RestVerifyError, RestVerifyFuture,
    VerifiedRestSession,
};

use crate::user_directory::FjallUserDirectory;

/// Verifies REST request presentations against the session-family store,
/// the nonce store and the live user directory. Never logs handles,
/// nonces or proofs.
pub(in crate::engine::server::server_launcher) struct RestSessionVerifierImpl {
    families: Arc<SessionFamilyStore>,
    nonces: Arc<RestNonceStore>,
    user_dir: Arc<FjallUserDirectory>,
    authority: String,
    audience: String,
}

impl RestSessionVerifierImpl {
    /// Build a verifier over the shared stores for one REST listener.
    pub(in crate::engine::server::server_launcher) fn new(
        families: Arc<SessionFamilyStore>,
        nonces: Arc<RestNonceStore>,
        user_dir: Arc<FjallUserDirectory>,
        authority: String,
        audience: String,
    ) -> Self {
        Self {
            families,
            nonces,
            user_dir,
            authority,
            audience,
        }
    }

    fn verify_now(
        &self,
        request: RestRequestPresentation,
        now_ns: u64,
    ) -> Result<VerifiedRestSession, RestVerifyError> {
        // 1. The presentation must target this listener.
        if request.audience != self.audience || request.authority != self.authority {
            return Err(RestVerifyError::Unauthorized);
        }
        // 2. The handle must name a live generation.
        let Some(snapshot) = self.families.snapshot_for_handle(&request.handle) else {
            return Err(RestVerifyError::Unauthorized);
        };
        // 3. The holder proof is checked BEFORE the nonce is consumed so a
        //    failed proof never burns a legitimately issued nonce.
        let fields = RestRequestProofFields {
            handle_digest: snapshot.handle_digest,
            generation: snapshot.generation.as_u64(),
            generation_nonce: *snapshot.generation_nonce.as_bytes(),
            request_nonce: *request.nonce.as_bytes(),
            audience: request.audience.clone(),
            authority: request.authority.clone(),
            method: request.method.clone(),
            path: request.path.clone(),
            content_type: request.content_type.clone(),
            request_id: request.request_id,
            body_sha256: request.body_sha256,
        };
        let transcript = build_rest_request_proof_transcript(&fields);
        if !snapshot.holder.verify(&transcript, &request.proof) {
            return Err(RestVerifyError::Unauthorized);
        }
        // 4. Exactly one caller wins the one-use nonce.
        let permit = self
            .nonces
            .consume(
                &self.families,
                &request.handle,
                &request.nonce,
                &request.audience,
                now_ns,
            )
            .map_err(|error| match error {
                RestNonceError::CapReached => RestVerifyError::Capacity,
                RestNonceError::Entropy => RestVerifyError::Unavailable,
                _ => RestVerifyError::Unauthorized,
            })?;
        // 5. Directory recheck on the live snapshot (mirrors the sync
        //    connection flow's `FjallUserDirectory::session_admission`).
        let snap = permit.snapshot();
        let Some(state) = self.user_dir.state_by_user_id(&snap.user_id) else {
            return Err(RestVerifyError::Unauthorized);
        };
        if state.disabled || state.credentials_quarantined {
            return Err(RestVerifyError::Unauthorized);
        }
        if state.credential_epoch != snap.credential_epoch {
            return Err(RestVerifyError::Unauthorized);
        }
        if snap.credential_id.is_empty() {
            // Password (SCRAM) family: password login must not be disabled.
            if state.password_login_disabled {
                return Err(RestVerifyError::Unauthorized);
            }
        } else {
            // Key family: the named key credential must be active, on the
            // current epoch, and Ed25519.
            let Ok(Some(record)) = self
                .user_dir
                .lookup_auth_key(&snap.user_id, &snap.credential_id)
            else {
                return Err(RestVerifyError::Unauthorized);
            };
            if !(record.is_active()
                && record.credential_version == state.credential_epoch
                && record.algorithm == AuthKeyAlgorithm::Ed25519)
            {
                return Err(RestVerifyError::Unauthorized);
            }
        }
        Ok(VerifiedRestSession {
            internal_identity: snap.internal_identity,
            user_id: snap.user_id,
            credential_id: snap.credential_id.clone(),
            audience: snap.audience.clone(),
        })
    }
}

impl RestSessionVerifier for RestSessionVerifierImpl {
    fn verify(&self, request: RestRequestPresentation, now_ns: u64) -> RestVerifyFuture<'_> {
        Box::pin(async move { self.verify_now(request, now_ns) })
    }
}
