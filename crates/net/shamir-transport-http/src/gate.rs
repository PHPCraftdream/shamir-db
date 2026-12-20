use crate::config::Endpoint;
use bytes::Bytes;
use std::future::Future;
use std::net::SocketAddr;

/// Authentication header cardinality; bytes are never interpreted here.
#[derive(Clone, Copy, Debug)]
pub enum AuthHeader<'a> {
    /// The request has no Authorization header.
    Missing,
    /// The request has exactly one Authorization header.
    Single(&'a [u8]),
    /// The request has multiple Authorization headers.
    Multiple,
}

/// TCP peer information; forwarded-for values are raw and untrusted.
#[derive(Clone, Debug)]
pub struct PeerInfo {
    /// Remote TCP peer address.
    pub addr: SocketAddr,
    /// Whether the connection uses TLS.
    pub tls: bool,
    /// Raw values of the forwarded-for headers.
    pub forwarded_for: Vec<Vec<u8>>,
}

/// Authentication decision from the application.
#[derive(Debug)]
pub enum GateDecision<G> {
    /// Authentication succeeded with this grant.
    Allow(G),
    /// Authentication failed or credentials are missing.
    Unauthorized,
    /// The authenticated caller is forbidden, with an application code.
    Forbidden(String),
    /// Authentication is rate-limited for the given retry interval.
    RateLimited {
        /// Seconds before a retry is appropriate.
        retry_after_secs: u64,
    },
    /// Authentication is temporarily unavailable for the given retry interval.
    Unavailable {
        /// Seconds before a retry is appropriate.
        retry_after_secs: u64,
    },
}

/// Application-provided authentication boundary.
pub trait TokenGate: Send + Sync + 'static {
    /// Grant type retained for an authenticated request.
    type Grant: Send + Sync + 'static;
    /// Native async trait methods preserve `Send` for spawned connection futures; this crate's MSRV is Rust 1.85+.
    fn authenticate<'a>(
        &'a self,
        auth: AuthHeader<'a>,
        endpoint: Endpoint,
        peer: PeerInfo,
    ) -> impl Future<Output = GateDecision<Self::Grant>> + Send + 'a;
}

/// Request-local metadata forwarded from the HTTP request head to the application.
///
/// The transport preserves raw selector values and does not interpret the
/// selector. `bodyless` describes the received request body, not any synthetic
/// body the application may supply.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct RequestMetadata {
    /// Raw values of `X-Shamir-Body-Codec`, preserving duplicate cardinality.
    pub body_codec_values: Vec<Vec<u8>>,
    /// Whether this is the synthetic bodyless request path.
    pub bodyless: bool,
    /// Whether this request is selector-eligible under the numeric body-codec
    /// selector contract.
    pub selector_eligible: bool,
    /// Complete raw request-body bytes when available, for application-coded denials.
    pub request_body: Option<Bytes>,
}

/// Per-connection admission hook. A TCP dependency is also transitively needed by `shamir-transport-tcp` for its TLS material helpers and bind policy; there is no direct application dependency.
pub trait ConnAdmission: Send + Sync + 'static {
    /// Admits a peer and returns a permit held for the connection, or rejects it.
    fn admit(&self, peer: &SocketAddr) -> Option<Box<dyn Send + Sync>>;
}
