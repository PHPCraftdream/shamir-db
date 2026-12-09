use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use bytes::Bytes;
use shamir_connect::server::conn_services::ConnectionServices;
use shamir_connect::server::session::Session;
use shamir_connect::server::token::{Endpoint as TokenEndpoint, Verified};
use shamir_query_types::wire::preflight::{
    decode_db_request, encode_reply, parse_body_codec_header, sniff_root, BodyCodec,
    BodyCodecHeaderError, DecodedRequest,
};
use shamir_query_types::wire::{DbRequest, DbResponse};
use shamir_transport_http::{ExecOutcome, ExecStatus, RequestMetadata, RestExecutor};

use crate::config::NativeDbHandler;
use crate::security::tokens::TokenService;

use super::bucket::{BucketCache, BucketError};
use super::scope::{classify_request, Decision};
use super::RestGateRails;

type OwnerName = dyn Fn(&[u8; 16]) -> String + Send + Sync;

/// STRICT-DECODERS (#2203 part b): a NAMED REST peer request must be exactly
/// one value: the strict full-extent scan (linear, non-recursive) accepts only
/// a body whose single value consumes the whole input. The DEPTH-ONLY gate in
/// `execute` (`msgpack_extent::depth_exceeds`) runs BEFORE the classified
/// decode below (whose named arm walks the alias caps recursively), so no
/// recursive stage starts on a nesting bomb. A numeric body is already
/// consumed exactly by `wire_decode`. Trailing bytes and malformed, truncated,
/// oversize or over-deep input keep the typed `BadRequest` / `invalid_request`
/// refusal; valid single-value bodies behave exactly as before.
fn named_body_is_one_value(body: &[u8]) -> bool {
    shamir_connect::common::msgpack_extent::scan_depth(body) == Some(body.len())
}
pub type NativeHandler = dyn for<'a> Fn(
        &'a Session,
        DbRequest,
        &'a ConnectionServices,
        BodyCodec,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<u8>, String>> + Send + 'a>>
    + Send
    + Sync;

/// R4b-1 — internal rid-capable closure shape. The trailing `Option<u32>` is
/// the client's OPTIONAL transport request id forwarded from the token
/// WebSocket. Both the legacy public [`NativeHandler`] alias and this
/// rid-capable shape end with the per-request `BodyCodec`, forwarded to the
/// reply encode; the plain [`NativeHandler`] closure still carries no client
/// request id — it flows through this adapter with `None`.
type NativeHandlerRid = dyn for<'a> Fn(
        &'a Session,
        DbRequest,
        &'a ConnectionServices,
        Option<u32>,
        BodyCodec,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<u8>, String>> + Send + 'a>>
    + Send
    + Sync;

/// Native typed handler adapter for requests accepted by REST scope policy.
pub struct ScopedHandler {
    handler: Arc<NativeHandlerRid>,
}

impl ScopedHandler {
    /// Wrap the native database handler contract.
    pub fn new<H>(handler: Arc<H>) -> Self
    where
        H: NativeDbHandler + ?Sized + 'static,
    {
        // R4b-1 — the dispatch closure forwards the OPTIONAL client rid into
        // the rid-carrying native contract so the server can attach it to the
        // in-flight activity entry; implementors using the trait default
        // simply ignore it.
        let dispatch: Arc<NativeHandlerRid> =
            Arc::new(move |session, request, conn, client_rid, codec| {
                let handler = Arc::clone(&handler);
                Box::pin(async move {
                    handler
                        .handle_decoded_with_request_id(session, request, conn, client_rid, codec)
                        .await
                })
            });
        Self { handler: dispatch }
    }

    /// Legacy public constructor over a plain [`NativeHandler`] closure. The
    /// wrapped closure carries no client rid (`None`), exactly as before.
    pub fn with_handler(handler: Arc<NativeHandler>) -> Self {
        let dispatch: Arc<NativeHandlerRid> = Arc::new(move |session, request, conn, _, codec| {
            let handler = Arc::clone(&handler);
            Box::pin(async move { handler(session, request, conn, codec).await })
        });
        Self { handler: dispatch }
    }

    /// Token auth/scope gate shared by both entry points.
    fn authorize(
        &self,
        session: &Session,
        request: &DbRequest,
        endpoint: TokenEndpoint,
    ) -> Result<(), HandleDenial> {
        let shamir_connect::server::SessionOrigin::Token(origin) = &session.origin else {
            return Err(HandleDenial::Forbidden("token_request_denied"));
        };
        let (mode, _, databases) = origin.scope();
        let decision = classify_request(request, mode, databases, endpoint);
        match decision {
            Decision::Allowed(_) => Ok(()),
            Decision::Denied(code) => Err(HandleDenial::Forbidden(code)),
            Decision::NotSupported(code) => Err(HandleDenial::BadRequest(code)),
        }
    }

    pub async fn handle(
        &self,
        session: &Session,
        request: DbRequest,
        endpoint: TokenEndpoint,
        conn: &ConnectionServices,
        codec: BodyCodec,
    ) -> Result<Vec<u8>, HandleDenial> {
        self.authorize(session, &request, endpoint)?;
        // REST and other non-dispatch callers have no client rid: `None`.
        (self.handler)(session, request, conn, None, codec)
            .await
            .map_err(|_| HandleDenial::ApplicationError)
    }

    /// R4b-1 — token-WebSocket entry point: forwards the OPTIONAL envelope
    /// `rid` past the token auth/scope gates into the native dispatch, so it
    /// reaches the server's in-flight activity registration. Gates, ordering
    /// and denial codes are identical to [`Self::handle`].
    pub async fn handle_with_request_id(
        &self,
        session: &Session,
        request: DbRequest,
        endpoint: TokenEndpoint,
        conn: &ConnectionServices,
        request_id: Option<u32>,
        codec: BodyCodec,
    ) -> Result<Vec<u8>, HandleDenial> {
        self.authorize(session, &request, endpoint)?;
        (self.handler)(session, request, conn, request_id, codec)
            .await
            .map_err(|_| HandleDenial::ApplicationError)
    }
}

/// Result code for typed scoped-handler rejections.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HandleDenial {
    Forbidden(&'static str),
    BadRequest(&'static str),
    ApplicationError,
}

/// Concrete REST executor over the native database handler.
pub struct RestHandler {
    service: Arc<TokenService>,
    handler: ScopedHandler,
    clock: Arc<dyn Fn() -> Option<u64> + Send + Sync>,
    username: Arc<OwnerName>,
    buckets: Arc<BucketCache>,
}

impl RestHandler {
    /// Constructs the REST gate and executor for T3b-3 listener wiring.
    pub fn new<H>(
        service: Arc<TokenService>,
        handler: Arc<H>,
        clock: Arc<dyn Fn() -> Option<u64> + Send + Sync>,
        username: Arc<OwnerName>,
        rails: RestGateRails,
    ) -> (super::RestGate, Self)
    where
        H: NativeDbHandler + ?Sized + 'static,
    {
        let buckets = Arc::new(BucketCache::default());
        let gate = super::RestGate::new_with_buckets(
            Arc::clone(&service),
            Arc::clone(&clock),
            rails,
            Arc::clone(&buckets),
        );
        metrics::describe_counter!(
            "shamir_token_request_denied_total",
            metrics::Unit::Count,
            "REST token requests denied by endpoint scope policy"
        );
        metrics::counter!("shamir_token_request_denied_total", "endpoint" => "rest").increment(0);
        metrics::describe_histogram!(
            "shamir_token_request_duration_seconds",
            metrics::Unit::Seconds,
            "REST token request execution duration"
        );
        let executor = Self {
            service,
            handler: ScopedHandler::new(handler),
            clock,
            username,
            buckets,
        };
        (gate, executor)
    }

    pub fn with_scoped_handler(
        service: Arc<TokenService>,
        handler: ScopedHandler,
        clock: Arc<dyn Fn() -> Option<u64> + Send + Sync>,
        username: Arc<OwnerName>,
    ) -> Self {
        Self {
            service,
            handler,
            clock,
            username,
            buckets: Arc::new(BucketCache::default()),
        }
    }

    fn rate_limited(retry: u32, codec: BodyCodec) -> ExecOutcome {
        let seconds = retry.max(1);
        let mut outcome = Self::error("rate_limited", ExecStatus::RateLimited, codec);
        outcome.retry_after_secs = Some(u64::from(seconds));
        outcome
    }

    fn error(code: &'static str, status: ExecStatus, codec: BodyCodec) -> ExecOutcome {
        Self::error_with_message(code, code, status, codec)
    }

    /// Gate-specific refusal: SAME code and status as the generic
    /// invalid_request helper, but a distinctive message so tests and
    /// logs can pin the EARLY depth-gate refusal against any later
    /// decode/preflight refusal of the same code. The reply is encoded in
    /// the codec the request body classifies as (named when unclassifiable).
    fn depth_limit_error(codec: BodyCodec) -> ExecOutcome {
        Self::error_with_message(
            "invalid_request",
            &format!(
                "request container nesting exceeds the protocol depth limit ({})",
                shamir_connect::common::msgpack_extent::DEFAULT_MAX_DEPTH
            ),
            ExecStatus::BadRequest,
            codec,
        )
    }

    fn selected_codec(
        metadata: &RequestMetadata,
    ) -> Result<Option<BodyCodec>, BodyCodecHeaderError> {
        parse_body_codec_header(metadata.body_codec_values.iter().map(Vec::as_slice))
    }

    fn error_with_message(
        code: &'static str,
        message: &str,
        status: ExecStatus,
        codec: BodyCodec,
    ) -> ExecOutcome {
        let response = DbResponse::Error {
            code: code.to_string(),
            message: message.to_string(),
        };
        match encode_reply(&response, codec) {
            Ok(body) => ExecOutcome {
                status,
                body: Bytes::from(body),
                retry_after_secs: None,
                hold: None,
            },
            Err(_) => ExecOutcome {
                status: ExecStatus::InternalServerError,
                body: Bytes::new(),
                retry_after_secs: None,
                hold: None,
            },
        }
    }
}

impl RestExecutor<Verified> for RestHandler {
    fn execute<'a>(
        &'a self,
        grant: &'a Verified,
        body: Bytes,
    ) -> impl std::future::Future<Output = ExecOutcome> + Send + 'a {
        self.execute_with_metadata(
            grant,
            body,
            RequestMetadata {
                body_codec_values: Vec::new(),
                bodyless: false,
                selector_eligible: false,
                request_body: None,
            },
        )
    }

    async fn execute_with_metadata(
        &self,
        grant: &Verified,
        body: Bytes,
        metadata: RequestMetadata,
    ) -> ExecOutcome {
        let started = std::time::Instant::now();
        // Selector resolution FIRST for eligible bodyless requests: an
        // invalid or duplicate selector is a status-only 400 before any
        // clock/validity error can mask it; an absent selector is Named.
        // Non-bodyless requests keep the body-root sniff for early
        // clock/validity refusals.
        let request_codec = if metadata.bodyless {
            match Self::selected_codec(&metadata) {
                Ok(Some(codec)) => codec,
                Ok(None) => BodyCodec::Named,
                Err(_) => {
                    return ExecOutcome {
                        status: ExecStatus::BadRequest,
                        body: Bytes::new(),
                        retry_after_secs: None,
                        hold: None,
                    }
                }
            }
        } else {
            sniff_root(metadata.request_body.as_deref().unwrap_or(&body))
                .unwrap_or(BodyCodec::Named)
        };
        let Some(now_ns) = (self.clock)() else {
            return Self::error("server_busy", ExecStatus::Unavailable, request_codec);
        };
        if !self.service.still_valid(grant, now_ns) {
            return Self::error("unauthorized", ExecStatus::Unauthorized, request_codec);
        }
        // DEPTH-ONLY gate FIRST: refuses ONLY confirmed container nesting
        // past the protocol limit, before the recursive alias-cap walk of the
        // named decode below; malformed/truncated/oversize bodies keep
        // reaching the classified decode with their prior specific refusals.
        let decoded_body = metadata.request_body.as_deref().unwrap_or(&body);
        if !metadata.bodyless
            && shamir_connect::common::msgpack_extent::depth_exceeds(
                decoded_body,
                shamir_connect::common::msgpack_extent::DEFAULT_MAX_INPUT,
                shamir_connect::common::msgpack_extent::DEFAULT_MAX_DEPTH,
            )
        {
            return Self::depth_limit_error(request_codec);
        }
        let DecodedRequest { request, codec } = match decode_db_request(decoded_body) {
            Ok(decoded) => decoded,
            Err(err) => {
                let error_codec = if metadata.bodyless {
                    request_codec
                } else {
                    err.reply_codec()
                };
                return Self::error("invalid_request", ExecStatus::BadRequest, error_codec);
            }
        };
        let reply_codec = if metadata.bodyless {
            request_codec
        } else {
            codec
        };
        if matches!(codec, BodyCodec::Named) && !named_body_is_one_value(decoded_body) {
            return Self::error("invalid_request", ExecStatus::BadRequest, reply_codec);
        }
        let record = grant.state.record();
        let decision = classify_request(
            &request,
            record.mode,
            record.databases.as_deref(),
            TokenEndpoint::Rest,
        );
        let operation = match decision {
            Decision::Denied(code) => {
                metrics::counter!("shamir_token_request_denied_total", "endpoint" => "rest")
                    .increment(1);
                return Self::error(code, ExecStatus::Forbidden, reply_codec);
            }
            Decision::NotSupported(code) => {
                return Self::error(code, ExecStatus::BadRequest, reply_codec)
            }
            Decision::Allowed(operation) => operation,
        };
        tracing::trace!(operation = operation.label(), "rest request admitted");
        let (_, session) =
            match self
                .buckets
                .session_for(grant, (self.username)(&record.owner_user_id), now_ns)
            {
                Ok(pair) => pair,
                Err(BucketError::RateLimited(retry)) => {
                    self.service.counters().record_post_auth_rejection();
                    return Self::rate_limited(retry, reply_codec);
                }
                Err(BucketError::Unavailable) => {
                    return Self::error("server_busy", ExecStatus::Unavailable, reply_codec)
                }
            };
        // REST creates no subscription and disables push; conn_id is unused by this request path.
        let conn = ConnectionServices::without_push(0);
        let Some(execution_now_ns) = (self.clock)() else {
            return Self::error("server_busy", ExecStatus::Unavailable, reply_codec);
        };
        if !self.service.still_valid(grant, execution_now_ns) {
            return Self::error("unauthorized", ExecStatus::Unauthorized, reply_codec);
        }
        let handler =
            self.handler
                .handle(&session, request, TokenEndpoint::Rest, &conn, reply_codec);
        let (result, hold) = crate::byte_budget::run_with_handoff(handler).await;
        metrics::histogram!("shamir_token_request_duration_seconds", "endpoint" => "rest")
            .record(started.elapsed().as_secs_f64());
        match result {
            Ok(response) => ExecOutcome {
                status: ExecStatus::Ok,
                body: Bytes::from(response),
                retry_after_secs: None,
                hold: hold.map(|guard| Box::new(guard) as Box<dyn Send + Sync>),
            },
            Err(HandleDenial::Forbidden(code)) => {
                metrics::counter!("shamir_token_request_denied_total", "endpoint" => "rest")
                    .increment(1);
                Self::error(code, ExecStatus::Forbidden, reply_codec)
            }
            Err(HandleDenial::BadRequest(code)) => {
                Self::error(code, ExecStatus::BadRequest, reply_codec)
            }
            Err(HandleDenial::ApplicationError) => {
                Self::error("application_error", ExecStatus::Ok, reply_codec)
            }
        }
    }
}
