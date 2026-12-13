use std::fmt;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use bytes::Bytes;
use http_body_util::{BodyExt, Full, LengthLimitError, Limited};
use hyper::client::conn::http1::{self, SendRequest};
use hyper::header::{
    HeaderMap, HeaderName, HeaderValue, ACCEPT, AUTHORIZATION, CONNECTION, CONTENT_ENCODING,
    CONTENT_LENGTH, CONTENT_TYPE, HOST, RETRY_AFTER,
};
use hyper::{Method, Request, Uri, Version};
use hyper_util::rt::TokioIo;
use rustls::pki_types::ServerName;
use scc::Bag;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

use shamir_query_types::wire::preflight::BodyCodec;

use super::status::parse_retry_after;
use super::{build_connector, parse_server_name, TokenEndpoint, TokenScheme};
use crate::error::{ClientError, CloseCause};

const PATH_REQUEST: &str = "/shamir/v1/request";
const PATH_PING: &str = "/shamir/v1/ping";
const MEDIA_MSGPACK: &str = "application/msgpack";

const MAX_RESPONSE_BODY: usize = 16 * 1024 * 1024;
const MAX_IDLE: usize = 4;
const MAX_BUF_SIZE: usize = 64 * 1024;

/// Raw HTTP reply; mapping to results lives in `status.rs`.
pub(crate) struct TokenReply {
    pub(crate) status: u16,
    pub(crate) content_type_msgpack: bool,
    pub(crate) has_content_encoding: bool,
    pub(crate) retry_after: Option<Duration>,
    pub(crate) body: Bytes,
}

// The body of a login reply carries a bearer token: never print it.
impl fmt::Debug for TokenReply {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TokenReply")
            .field("status", &self.status)
            .field("body_len", &self.body.len())
            .finish_non_exhaustive()
    }
}

enum Outcome {
    Reply { reply: TokenReply, reusable: bool },
    NotWritten,
    Failed(ClientError),
}

struct TlsDial {
    connector: TlsConnector,
    server_name: ServerName<'static>,
}

/// HTTP/1.1 client over a small lock-free pool of idle connections. An
/// anonymous transport sends no `Authorization` header and is only used for
/// one-shot requests on fresh connections.
pub(crate) struct TokenTransport {
    addr: SocketAddr,
    tls: Option<TlsDial>,
    host: HeaderValue,
    authorization: Option<HeaderValue>,
    connect_timeout: Option<Duration>,
    request_timeout: Option<Duration>,
    pool: Bag<SendRequest<Full<Bytes>>>,
    idle: AtomicUsize,
    single_connection: bool,
}

impl TokenTransport {
    /// Dials up front and parks the connection in the pool.
    pub(crate) async fn connect(
        endpoint: &TokenEndpoint,
        authorization: HeaderValue,
        connect_timeout: Option<Duration>,
        request_timeout: Option<Duration>,
    ) -> Result<Self, ClientError> {
        let transport = Self::new(
            endpoint,
            Some(authorization),
            connect_timeout,
            request_timeout,
        )?;
        let sender = transport.dial_timed(None).await?;
        transport.release(sender);
        Ok(transport)
    }

    /// Dials exactly once. Requests may only use the initially dialed sender.
    pub(crate) async fn connect_once(
        endpoint: &TokenEndpoint,
        authorization: HeaderValue,
        connect_timeout: Option<Duration>,
        request_timeout: Option<Duration>,
    ) -> Result<Self, ClientError> {
        Self::connect_once_with_tcp_deadline(
            endpoint,
            authorization,
            connect_timeout,
            request_timeout,
            None,
        )
        .await
    }

    /// [`Self::connect_once`] with an OPTIONAL absolute deadline bounding
    /// ONLY the TCP dial (DNS is expected to be resolved by the caller —
    /// the endpoint carries a `SocketAddr`). `connect_timeout` keeps its
    /// legacy meaning unchanged: it always caps the WHOLE establishment
    /// (TCP + TLS + the HTTP/1.1 handshake) as an overall relative limit,
    /// whether or not a deadline is given; the deadline only ADDITIONALLY
    /// bounds the TCP dial and never extends the overall cap. Legacy
    /// default semantics are unchanged (`None`).
    pub(crate) async fn connect_once_with_tcp_deadline(
        endpoint: &TokenEndpoint,
        authorization: HeaderValue,
        connect_timeout: Option<Duration>,
        request_timeout: Option<Duration>,
        tcp_deadline: Option<tokio::time::Instant>,
    ) -> Result<Self, ClientError> {
        let mut transport = Self::new(
            endpoint,
            Some(authorization),
            connect_timeout,
            request_timeout,
        )?;
        transport.single_connection = true;
        let sender = transport.dial_timed(tcp_deadline).await?;
        transport.release(sender);
        Ok(transport)
    }

    /// No `Authorization` header and no up-front dial.
    pub(crate) fn anonymous(
        endpoint: &TokenEndpoint,
        connect_timeout: Option<Duration>,
        request_timeout: Option<Duration>,
    ) -> Result<Self, ClientError> {
        Self::new(endpoint, None, connect_timeout, request_timeout)
    }

    /// One request on a brand-new connection that is never pooled.
    pub(crate) async fn post_fresh(
        &self,
        path: &'static str,
        body: Bytes,
        max_body: usize,
    ) -> Result<TokenReply, ClientError> {
        let mut sender = self.dial_timed(None).await?;
        let req = self.build(Method::POST, path, body, None);
        let outcome = match self.request_timeout {
            Some(limit) => tokio::time::timeout(limit, Self::attempt(&mut sender, req, max_body))
                .await
                .map_err(|_| ClientError::RequestTimeout(limit))?,
            None => Self::attempt(&mut sender, req, max_body).await,
        };
        match outcome {
            Outcome::Reply { reply, .. } => Ok(reply),
            Outcome::NotWritten => Err(ClientError::ConnectionClosed(CloseCause::PeerEof)),
            Outcome::Failed(err) => Err(err),
        }
    }

    fn new(
        endpoint: &TokenEndpoint,
        authorization: Option<HeaderValue>,
        connect_timeout: Option<Duration>,
        request_timeout: Option<Duration>,
    ) -> Result<Self, ClientError> {
        let tls = match endpoint.scheme() {
            TokenScheme::Https(trust) => Some(TlsDial {
                connector: build_connector(trust)?,
                server_name: parse_server_name(endpoint.server_name())?,
            }),
            TokenScheme::PlainLoopback => None,
        };
        let host = HeaderValue::from_str(&endpoint.host_header())
            .map_err(|_| ClientError::handshake("invalid host header"))?;
        Ok(Self {
            addr: endpoint.addr(),
            tls,
            host,
            authorization,
            connect_timeout,
            request_timeout,
            pool: Bag::default(),
            idle: AtomicUsize::new(0),
            single_connection: false,
        })
    }

    /// `POST /shamir/v1/request`. A `Numeric` request carries the shared
    /// `x-shamir-body-codec: numeric` header; `Named` sends NO such header
    /// (the HTTP request stays byte-identical to the pre-codec client).
    pub(crate) async fn post_request(
        &self,
        body: Vec<u8>,
        codec: BodyCodec,
    ) -> Result<TokenReply, ClientError> {
        let codec_header = match codec {
            BodyCodec::Named => None,
            BodyCodec::Numeric => Some(HeaderValue::from_static("numeric")),
        };
        self.round_trip(Method::POST, PATH_REQUEST, Bytes::from(body), codec_header)
            .await
    }

    /// `GET /shamir/v1/ping` WITHOUT a codec selector — the named helper
    /// for existing callers: byte-identical to the pre-codec client.
    #[cfg(test)]
    pub(crate) async fn get_ping(&self) -> Result<TokenReply, ClientError> {
        self.get_ping_with_codec(BodyCodec::Named).await
    }

    /// `GET /shamir/v1/ping` with the bodyless codec selector: a `Numeric`
    /// request carries `x-shamir-body-codec: numeric` (the GET is bodyless,
    /// so the header is the only codec signal — the server's synthetic Ping
    /// reply is written in the selected codec); `Named` sends NO header.
    /// A complete POST is never selected by this header — the body sniff
    /// wins there regardless of what `get_ping_with_codec` would send.
    pub(crate) async fn get_ping_with_codec(
        &self,
        codec: BodyCodec,
    ) -> Result<TokenReply, ClientError> {
        let codec_header = match codec {
            BodyCodec::Named => None,
            BodyCodec::Numeric => Some(HeaderValue::from_static("numeric")),
        };
        self.round_trip(Method::GET, PATH_PING, Bytes::new(), codec_header)
            .await
    }

    /// Drops every pooled connection.
    pub(crate) async fn close(&self) {
        while self.pool.pop().is_some() {
            self.idle.fetch_sub(1, Ordering::AcqRel);
        }
    }

    async fn round_trip(
        &self,
        method: Method,
        path: &'static str,
        body: Bytes,
        codec_header: Option<HeaderValue>,
    ) -> Result<TokenReply, ClientError> {
        if self.single_connection {
            return self.round_trip_once(method, path, body, codec_header).await;
        }
        let mut fresh = false;
        loop {
            let mut sender = if fresh {
                self.dial_timed(None).await?
            } else {
                self.acquire().await?
            };
            let req = self.build(method.clone(), path, body.clone(), codec_header.clone());
            let outcome = match self.request_timeout {
                Some(limit) => {
                    tokio::time::timeout(limit, Self::attempt(&mut sender, req, MAX_RESPONSE_BODY))
                        .await
                        .map_err(|_| ClientError::RequestTimeout(limit))?
                }
                None => Self::attempt(&mut sender, req, MAX_RESPONSE_BODY).await,
            };
            match outcome {
                Outcome::Reply { reply, reusable } => {
                    if reusable {
                        self.release(sender);
                    }
                    return Ok(reply);
                }
                Outcome::NotWritten if !fresh => fresh = true,
                Outcome::NotWritten => {
                    return Err(ClientError::ConnectionClosed(CloseCause::PeerEof));
                }
                Outcome::Failed(err) => return Err(err),
            }
        }
    }

    /// cancel-safe: NO — dropping the future drops the sole sender, and the
    /// peer may already have received the request. There is no retry path.
    async fn round_trip_once(
        &self,
        method: Method,
        path: &'static str,
        body: Bytes,
        codec_header: Option<HeaderValue>,
    ) -> Result<TokenReply, ClientError> {
        let mut sender = self
            .pool
            .pop()
            .ok_or(ClientError::ConnectionClosed(CloseCause::PeerEof))?;
        self.idle.fetch_sub(1, Ordering::AcqRel);
        let req = self.build(method, path, body, codec_header);
        let attempt = Self::attempt(&mut sender, req, MAX_RESPONSE_BODY);
        let outcome = match self.request_timeout {
            Some(limit) => tokio::time::timeout(limit, attempt)
                .await
                .map_err(|_| ClientError::RequestTimeout(limit))?,
            None => attempt.await,
        };
        match outcome {
            Outcome::Reply { reply, reusable } => {
                if reusable {
                    self.release(sender);
                }
                Ok(reply)
            }
            Outcome::NotWritten => Err(ClientError::ConnectionClosed(CloseCause::PeerEof)),
            Outcome::Failed(err) => Err(err),
        }
    }

    fn build(
        &self,
        method: Method,
        path: &'static str,
        body: Bytes,
        codec_header: Option<HeaderValue>,
    ) -> Request<Full<Bytes>> {
        let msgpack = method == Method::POST;
        let mut req = Request::new(Full::new(body));
        *req.method_mut() = method;
        *req.uri_mut() = Uri::from_static(path);
        let headers = req.headers_mut();
        headers.insert(HOST, self.host.clone());
        if let Some(authorization) = &self.authorization {
            headers.insert(AUTHORIZATION, authorization.clone());
        }
        if msgpack {
            headers.insert(CONTENT_TYPE, HeaderValue::from_static(MEDIA_MSGPACK));
            headers.insert(ACCEPT, HeaderValue::from_static(MEDIA_MSGPACK));
        }
        if let Some(codec) = codec_header {
            headers.insert(
                HeaderName::from_static(shamir_query_types::wire::preflight::BODY_CODEC_HEADER),
                codec,
            );
        }
        req
    }

    async fn attempt(
        sender: &mut SendRequest<Full<Bytes>>,
        req: Request<Full<Bytes>>,
        max_body: usize,
    ) -> Outcome {
        if sender.ready().await.is_err() {
            return Outcome::NotWritten;
        }
        let resp = match sender.try_send_request(req).await {
            Ok(resp) => resp,
            Err(err) => {
                if err.message().is_some() {
                    return Outcome::NotWritten;
                }
                return Outcome::Failed(ClientError::Protocol(format!(
                    "http exchange failed: {}",
                    err.error()
                )));
            }
        };
        let (parts, body) = resp.into_parts();
        let declared = parts
            .headers
            .get(CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.trim().parse::<u64>().ok());
        if declared.is_some_and(|n| n > max_body as u64) {
            return Outcome::Failed(body_too_large());
        }
        let body = match Limited::new(body, max_body).collect().await {
            Ok(collected) => collected.to_bytes(),
            Err(err) if err.is::<LengthLimitError>() => {
                return Outcome::Failed(body_too_large());
            }
            Err(_) => {
                return Outcome::Failed(ClientError::Protocol("response body read failed".into()));
            }
        };
        let reusable = parts.version == Version::HTTP_11
            && !connection_close(&parts.headers)
            && !sender.is_closed();
        let reply = TokenReply {
            status: parts.status.as_u16(),
            content_type_msgpack: is_msgpack(&parts.headers),
            has_content_encoding: parts.headers.contains_key(CONTENT_ENCODING),
            retry_after: parts
                .headers
                .get(RETRY_AFTER)
                .and_then(|v| v.to_str().ok())
                .and_then(parse_retry_after),
            body,
        };
        Outcome::Reply { reply, reusable }
    }

    async fn acquire(&self) -> Result<SendRequest<Full<Bytes>>, ClientError> {
        while let Some(mut sender) = self.pool.pop() {
            self.idle.fetch_sub(1, Ordering::AcqRel);
            if sender.ready().await.is_ok() {
                return Ok(sender);
            }
        }
        self.dial_timed(None).await
    }

    fn release(&self, sender: SendRequest<Full<Bytes>>) {
        if self.idle.fetch_add(1, Ordering::AcqRel) >= MAX_IDLE {
            self.idle.fetch_sub(1, Ordering::AcqRel);
            return;
        }
        self.pool.push(sender);
    }

    /// One dial. `connect_timeout` keeps its legacy meaning: it caps the
    /// whole establishment as an overall relative limit. `tcp_deadline`
    /// ADDITIONALLY bounds only the TCP connect when given (an expired
    /// deadline yields [`ClientError::ConnectTimeout`] before any dial I/O).
    async fn dial_timed(
        &self,
        tcp_deadline: Option<tokio::time::Instant>,
    ) -> Result<SendRequest<Full<Bytes>>, ClientError> {
        let started = tokio::time::Instant::now();
        match self.connect_timeout {
            Some(limit) => tokio::time::timeout(limit, self.dial(tcp_deadline, started))
                .await
                .map_err(|_| ClientError::ConnectTimeout(limit))?,
            None => self.dial(tcp_deadline, started).await,
        }
    }

    /// [`ClientError::ConnectTimeout`] for an exhausted TCP deadline, with
    /// the TCP budget that was actually granted for this dial (the deadline
    /// minus the dial start; zero when already spent).
    fn deadline_exhausted(
        &self,
        tcp_deadline: tokio::time::Instant,
        started: tokio::time::Instant,
    ) -> ClientError {
        ClientError::ConnectTimeout(tcp_deadline.saturating_duration_since(started))
    }

    async fn dial(
        &self,
        tcp_deadline: Option<tokio::time::Instant>,
        started: tokio::time::Instant,
    ) -> Result<SendRequest<Full<Bytes>>, ClientError> {
        let tcp = match tcp_deadline {
            Some(deadline) => {
                // Pre-check so an already-expired deadline never polls the
                // dial (it would surface as a socket error, not a timeout).
                if tokio::time::Instant::now() >= deadline {
                    return Err(self.deadline_exhausted(deadline, started));
                }
                match tokio::time::timeout_at(deadline, TcpStream::connect(self.addr)).await {
                    Ok(attempt) => attempt?,
                    Err(_) => return Err(self.deadline_exhausted(deadline, started)),
                }
            }
            None => TcpStream::connect(self.addr).await?,
        };
        let _ = tcp.set_nodelay(true);
        let Some(tls) = &self.tls else {
            return handshake_io(tcp).await;
        };
        let stream = tls
            .connector
            .connect(tls.server_name.clone(), tcp)
            .await
            .map_err(|e| ClientError::tls("token connect", e))?;
        if stream.get_ref().1.alpn_protocol() != Some(&b"http/1.1"[..]) {
            return Err(ClientError::handshake("server did not negotiate http/1.1"));
        }
        handshake_io(stream).await
    }
}

async fn handshake_io<I>(io: I) -> Result<SendRequest<Full<Bytes>>, ClientError>
where
    I: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let mut builder = http1::Builder::new();
    builder.max_buf_size(MAX_BUF_SIZE);
    let (sender, conn) = builder
        .handshake::<_, Full<Bytes>>(TokioIo::new(io))
        .await
        .map_err(|e| ClientError::handshake_with("http1 handshake", e))?;
    tokio::spawn(async move {
        let _ = conn.await;
    });
    Ok(sender)
}

fn body_too_large() -> ClientError {
    ClientError::Protocol("response body too large".into())
}

fn is_msgpack(headers: &HeaderMap) -> bool {
    headers
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
        .is_some_and(|media| media.trim().eq_ignore_ascii_case(MEDIA_MSGPACK))
}

fn connection_close(headers: &HeaderMap) -> bool {
    headers
        .get_all(CONNECTION)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .any(|token| token.trim().eq_ignore_ascii_case("close"))
}
