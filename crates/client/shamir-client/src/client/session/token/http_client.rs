use shamir_query_types::batch::{BatchRequest, BatchResponse, VisibilityState, VisibilityWait};
use shamir_query_types::read::DdlOpStatus;
use shamir_query_types::wire::{DbRequest, DbResponse, CURRENT_QUERY_LANG_VERSION};
use zeroize::Zeroizing;

use shamir_query_types::wire::preflight::BodyCodec;

use super::options::TokenHttpOptions;
use super::request_filter::check_request_allowed;
use crate::client::api::encode_request_into;
use crate::client::transport::token::{map_ping_reply, map_reply, TokenTransport};
use crate::error::ClientError;

/// Token-authenticated client over the REST endpoint. Supports only
/// `ping`, `execute`, `wait_for_visibility` and `get_ddl_op_status`.
pub struct TokenHttpClient {
    transport: TokenTransport,
    validate_ping_payload: bool,
    /// Read ONCE per request; `Named` keeps today's wire bytes.
    body_codec: BodyCodec,
}

impl TokenHttpClient {
    /// Dials the endpoint. The token is moved into a sensitive header and the
    /// `ApiToken` is zeroized when `opts` is dropped. Copies made by hyper in
    /// its write buffer and by rustls cannot be wiped.
    pub async fn connect(opts: TokenHttpOptions) -> Result<Self, ClientError> {
        let header = opts.token.authorization_header()?;
        let transport = TokenTransport::connect(
            &opts.endpoint,
            header,
            opts.connect_timeout,
            opts.request_timeout,
        )
        .await?;
        Ok(Self {
            transport,
            validate_ping_payload: false,
            body_codec: opts.body_codec,
        })
    }

    /// Dials without authenticating until the first request, like [`Self::connect`],
    /// but never opens a replacement connection or retries a request. Use
    /// sequentially: a concurrent request cannot acquire the sole in-use sender.
    /// Ping requires a typed `DbResponse::Pong` reply.
    /// cancel-safe: NO — a cancelled dial abandons the sole connection attempt.
    pub async fn connect_once(opts: TokenHttpOptions) -> Result<Self, ClientError> {
        let header = opts.token.authorization_header()?;
        let transport = TokenTransport::connect_once(
            &opts.endpoint,
            header,
            opts.connect_timeout,
            opts.request_timeout,
        )
        .await?;
        Ok(Self {
            transport,
            validate_ping_payload: true,
            body_codec: opts.body_codec,
        })
    }

    /// [`Self::connect_once`] with an absolute deadline bounding ONLY the
    /// TCP dial; `opts.connect_timeout` keeps its legacy meaning unchanged:
    /// it caps the WHOLE establishment (TCP dial included) as an overall
    /// relative limit, so the shorter of the two always wins and the
    /// deadline never extends that cap. Use sequentially like
    /// `connect_once`. cancel-safe: NO — a cancelled dial abandons the
    /// sole connection attempt.
    pub async fn connect_once_with_tcp_deadline(
        opts: TokenHttpOptions,
        tcp_deadline: tokio::time::Instant,
    ) -> Result<Self, ClientError> {
        let header = opts.token.authorization_header()?;
        let transport = TokenTransport::connect_once_with_tcp_deadline(
            &opts.endpoint,
            header,
            opts.connect_timeout,
            opts.request_timeout,
            Some(tcp_deadline),
        )
        .await?;
        Ok(Self {
            transport,
            validate_ping_payload: true,
            body_codec: opts.body_codec,
        })
    }

    /// cancel-safe: NO — a cancelled call may leave a request in flight.
    ///
    /// `ping` is the bodyless `GET /shamir/v1/ping` route: a client built
    /// with `BodyCodec::Numeric` carries the `x-shamir-body-codec: numeric`
    /// selector on it (the only codec signal a bodyless request has), a
    /// `Named` client sends no selector. The codec of a complete POST is
    /// never affected — that is chosen per request body by `request`.
    pub async fn ping(&self) -> Result<(), ClientError> {
        let reply = self.transport.get_ping_with_codec(self.body_codec).await?;
        if !self.validate_ping_payload {
            return map_ping_reply(reply);
        }
        match crate::visibility::map_response(map_reply(reply)?)? {
            DbResponse::Pong => Ok(()),
            _ => Err(ClientError::Protocol("expected Pong response".into())),
        }
    }

    /// Sends one request; requests outside the token allowlist are refused
    /// locally and nothing is sent.
    ///
    /// The encoded body handed to the transport cannot be wiped afterwards.
    /// cancel-safe: NO — a cancelled call may leave a request in flight.
    pub async fn request(&self, req: &DbRequest) -> Result<DbResponse, ClientError> {
        check_request_allowed(req)?;
        let mut body = Zeroizing::new(Vec::<u8>::new());
        // Codec read ONCE per request (wire-dict-3) into one local value
        // used for BOTH the encode and the header; `Named` is the
        // byte-identical `write_named` path with no codec header.
        let codec = self.body_codec;
        encode_request_into(&mut body, req, codec)?;
        let reply = self
            .transport
            .post_request(std::mem::take(&mut *body), codec)
            .await?;
        crate::visibility::map_response(map_reply(reply)?)
    }

    /// Executes a batch. Unlike `Client::execute`, no interner epochs are
    /// announced and no interner delta is merged into a cache.
    ///
    /// cancel-safe: NO — a cancelled call may leave a request in flight.
    pub async fn execute(
        &self,
        db: &str,
        batch: BatchRequest,
    ) -> Result<BatchResponse, ClientError> {
        let req = DbRequest::Execute {
            query_version: CURRENT_QUERY_LANG_VERSION,
            db: db.to_string(),
            batch,
        };
        match self.request(&req).await? {
            DbResponse::Batch { response } => Ok(response),
            other => Err(ClientError::Protocol(format!(
                "expected Batch, got {other:?}"
            ))),
        }
    }

    /// Observes settlement of `version` in `repo`.
    ///
    /// cancel-safe: NO — a cancelled call may leave a request in flight.
    pub async fn wait_for_visibility(
        &self,
        db: &str,
        repo: &str,
        version: u64,
        wait: VisibilityWait,
    ) -> Result<VisibilityState, ClientError> {
        crate::receipts::wait_for_visibility_via(
            |req| async move { self.request(&req).await },
            db,
            repo,
            version,
            wait,
        )
        .await
    }

    /// Status of a DDL operation, `None` if unknown.
    ///
    /// cancel-safe: NO — a cancelled call may leave a request in flight.
    pub async fn get_ddl_op_status(
        &self,
        db: &str,
        repo: &str,
        table: &str,
        op_id: &str,
    ) -> Result<Option<DdlOpStatus>, ClientError> {
        let req = DbRequest::GetDdlOpStatus {
            db: db.to_string(),
            repo: repo.to_string(),
            table: table.to_string(),
            op_id: op_id.to_string(),
        };
        match self.request(&req).await? {
            DbResponse::DdlOpStatus { status } => Ok(status),
            other => Err(ClientError::Protocol(format!(
                "expected DdlOpStatus, got {other:?}"
            ))),
        }
    }

    pub async fn close(self) {
        self.transport.close().await;
    }
}
