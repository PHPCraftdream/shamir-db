use std::time::Duration;

use super::api_token::ApiToken;
use crate::client::session::options::BodyCodec;
use crate::client::transport::token::TokenEndpoint;

const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const DEFAULT_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(30);
const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(60);

/// Options for [`TokenHttpClient::connect`](super::TokenHttpClient::connect).
#[non_exhaustive]
#[derive(Debug)]
pub struct TokenHttpOptions {
    pub endpoint: TokenEndpoint,
    pub token: ApiToken,
    pub connect_timeout: Option<Duration>,
    pub request_timeout: Option<Duration>,
    /// Request body codec (wire-dict-3); `Named` by default. On the REST
    /// path a `Numeric` request also sends `x-shamir-body-codec: numeric`.
    pub(super) body_codec: BodyCodec,
}

impl TokenHttpOptions {
    pub fn new(endpoint: TokenEndpoint, token: ApiToken) -> Self {
        Self {
            endpoint,
            token,
            connect_timeout: Some(DEFAULT_CONNECT_TIMEOUT),
            request_timeout: Some(DEFAULT_REQUEST_TIMEOUT),
            body_codec: BodyCodec::Numeric,
        }
    }

    pub fn with_connect_timeout(mut self, timeout: Option<Duration>) -> Self {
        self.connect_timeout = timeout;
        self
    }

    pub fn with_request_timeout(mut self, timeout: Option<Duration>) -> Self {
        self.request_timeout = timeout;
        self
    }

    /// Selects the request body codec (wire-dict-3); `Named` keeps today's
    /// wire bytes and sends no codec header.
    pub fn with_body_codec(mut self, body_codec: BodyCodec) -> Self {
        self.body_codec = body_codec;
        self
    }
}

/// Options for [`Client::connect_token_ws`](crate::Client::connect_token_ws).
///
/// `endpoint` must point at a `kind: http` listener; the route is
/// `GET /shamir/v1/ws`.
#[non_exhaustive]
#[derive(Debug)]
pub struct TokenWsOptions {
    pub endpoint: TokenEndpoint,
    pub token: ApiToken,
    pub connect_timeout: Option<Duration>,
    pub handshake_timeout: Option<Duration>,
    pub request_timeout: Option<Duration>,
    /// Request body codec (wire-dict-3); `Named` by default, keeping today's
    /// wire bytes. The data plane of the token WebSocket session uses the
    /// same shared request encoder and sniffing reply decoder as every other
    /// transport; this only selects which codec the encoder writes with.
    pub(super) body_codec: BodyCodec,
}

impl TokenWsOptions {
    pub fn new(endpoint: TokenEndpoint, token: ApiToken) -> Self {
        Self {
            endpoint,
            token,
            connect_timeout: Some(DEFAULT_CONNECT_TIMEOUT),
            handshake_timeout: Some(DEFAULT_HANDSHAKE_TIMEOUT),
            request_timeout: Some(DEFAULT_REQUEST_TIMEOUT),
            body_codec: BodyCodec::Numeric,
        }
    }

    pub fn with_connect_timeout(mut self, timeout: Option<Duration>) -> Self {
        self.connect_timeout = timeout;
        self
    }

    pub fn with_handshake_timeout(mut self, timeout: Option<Duration>) -> Self {
        self.handshake_timeout = timeout;
        self
    }

    pub fn with_request_timeout(mut self, timeout: Option<Duration>) -> Self {
        self.request_timeout = timeout;
        self
    }

    /// Selects the request body codec for the session (wire-dict-3);
    /// `Named` keeps today's wire bytes. Connect, handshake and request
    /// timeouts are left untouched.
    pub fn with_body_codec(mut self, body_codec: BodyCodec) -> Self {
        self.body_codec = body_codec;
        self
    }

    /// Internal read access to the selected codec; visible only within
    /// `crate::client::session` so sibling modules (`entry_ws`) can consume a
    /// `TokenWsOptions` without exposing the field outside the session.
    pub(in crate::client::session) fn body_codec(&self) -> BodyCodec {
        self.body_codec
    }
}
