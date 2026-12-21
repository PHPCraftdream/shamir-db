//! Session verification and operation dispatch traits for the REST transport.

use std::future::Future;
use std::pin::Pin;

use shamir_connect::common::credential::HolderProof;
use shamir_connect::common::handle::{SessionHandle, SessionIdentity};
use shamir_connect::server::rest_nonce::nonce::RestNonce;

/// Session verification failure reasons (always generic on the wire).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum RestVerifyError {
    /// Session handle, proof or nonce failed verification.
    #[error("rest session verification failed")]
    Unauthorized,
    /// Per-family outstanding-nonce capacity is exhausted.
    #[error("rest verifier capacity reached")]
    Capacity,
    /// The verifier cannot currently process requests.
    #[error("rest verifier unavailable")]
    Unavailable,
}

/// Operations that are intentionally unavailable over REST.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum RestUnsupportedOperation {
    /// Transactions are TCP-only.
    #[error("transactions are not available over REST")]
    Transaction,
    /// Cursors are TCP-only.
    #[error("cursors are not available over REST")]
    Cursor,
    /// Subscriptions are TCP-only.
    #[error("subscriptions are not available over REST")]
    Subscription,
    /// Replication is TCP-only.
    #[error("replication is not available over REST")]
    Replication,
    /// Credential administration is TCP-only.
    #[error("credential administration is not available over REST")]
    CredentialAdministration,
}

/// Dispatch failure reasons.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum RestDispatchError {
    /// The requested operation is not available over REST.
    #[error("operation is not available over REST: {0}")]
    Unsupported(RestUnsupportedOperation),
    /// The request body was rejected as malformed.
    #[error("invalid REST request body")]
    InvalidRequest,
    /// The operation failed internally.
    #[error("REST dispatch failed")]
    Internal,
}

/// Fully authenticated REST request, ready for verification and dispatch.
#[derive(Clone, PartialEq, Eq)]
pub struct RestRequestPresentation {
    /// Decoded session handle from the `Authorization` header.
    pub handle: SessionHandle,
    /// Decoded one-use nonce from the `x-shamir-rest-nonce` header.
    pub nonce: RestNonce,
    /// Decoded holder proof from the `x-shamir-proof` header.
    pub proof: HolderProof,
    /// Client request identifier from the `x-shamir-request-id` header.
    pub request_id: u32,
    /// HTTP method of the request.
    pub method: String,
    /// Request target path of the request.
    pub path: String,
    /// Authority this server is configured for.
    pub authority: String,
    /// REST session audience derived from the authority.
    pub audience: String,
    /// Request `Content-Type` value.
    pub content_type: String,
    /// SHA-256 digest of the exact request body bytes.
    pub body_sha256: [u8; 32],
    /// Exact request body length in bytes.
    pub body_len: usize,
}

impl core::fmt::Debug for RestRequestPresentation {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("RestRequestPresentation")
            .field("handle", &"<REDACTED>")
            .field("nonce", &"<REDACTED>")
            .field("proof", &"<REDACTED>")
            .field("request_id", &self.request_id)
            .field("method", &self.method)
            .field("path", &self.path)
            .field("authority", &self.authority)
            .field("audience", &self.audience)
            .field("content_type", &self.content_type)
            .field("body_sha256", &"<REDACTED>")
            .field("body_len", &self.body_len)
            .finish()
    }
}

/// Result of successful session verification.
#[derive(Clone, PartialEq, Eq)]
pub struct VerifiedRestSession {
    /// Internal session identity bound to the verified handle.
    pub internal_identity: SessionIdentity,
    /// Owner user identifier.
    pub user_id: [u8; 16],
    /// Credential identifier the session was opened with.
    pub credential_id: String,
    /// REST audience the proof was bound to.
    pub audience: String,
}

impl core::fmt::Debug for VerifiedRestSession {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("VerifiedRestSession")
            .field("internal_identity", &"<REDACTED>")
            .field("user_id", &"<REDACTED>")
            .field("credential_id", &"<REDACTED>")
            .field("audience", &self.audience)
            .finish()
    }
}

/// Future produced by [`RestSessionVerifier::verify`].
pub type RestVerifyFuture<'a> =
    Pin<Box<dyn Future<Output = Result<VerifiedRestSession, RestVerifyError>> + Send + 'a>>;

/// Future produced by [`RestDispatcher::dispatch`].
pub type RestDispatchFuture<'a> =
    Pin<Box<dyn Future<Output = Result<Vec<u8>, RestDispatchError>> + Send + 'a>>;

/// Verifies session handle, proof transcript and one-use nonce.
pub trait RestSessionVerifier: Send + Sync {
    /// Verify the session handle, proof transcript and one-use nonce;
    /// return the verified session or a generic failure.
    fn verify(&self, request: RestRequestPresentation, now_ns: u64) -> RestVerifyFuture<'_>;
}

/// Dispatches authenticated numeric requests.
pub trait RestDispatcher: Send + Sync {
    /// Dispatch the unchanged numeric request body and return numeric reply
    /// bytes.
    fn dispatch<'a>(
        &'a self,
        session: &'a VerifiedRestSession,
        request_id: u32,
        body: &'a [u8],
    ) -> RestDispatchFuture<'a>;
}
