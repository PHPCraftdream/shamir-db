use super::response::{canned, response};
use crate::config::HttpServerConfig;
use crate::gate::{AuthHeader, GateDecision, PeerInfo, TokenGate};
use crate::server::routes::ws::{WsRoute, WsUpgrade};
use bytes::Bytes;
use http::{header, HeaderMap, Request, Response, StatusCode};
use http_body_util::{combinators::BoxBody, BodyExt};
use hyper::body::Incoming;
use std::sync::Arc;

type UpgradeSlot<S> =
    tokio::sync::Mutex<Option<tokio::sync::oneshot::Sender<(S, hyper::upgrade::OnUpgrade)>>>;

pub(crate) struct Context<G, W = super::accept::NoWs>
where
    G: TokenGate,
    W: WsUpgrade<G::Grant>,
{
    pub cfg: Arc<HttpServerConfig>,
    pub gate: Arc<G>,
    pub peer: PeerInfo,
    pub ws: Arc<W>,
    pub upgrade: UpgradeSlot<W::Session>,
}

pub(crate) async fn handle<G, W>(
    request: Request<Incoming>,
    context: Arc<Context<G, W>>,
) -> Result<Response<BoxBody<Bytes, std::convert::Infallible>>, std::convert::Infallible>
where
    G: TokenGate,
    W: WsUpgrade<G::Grant>,
{
    if request.version() != http::Version::HTTP_11 {
        return Ok(canned(
            StatusCode::BAD_REQUEST,
            context.peer.tls,
            context.cfg.hsts,
        ));
    }
    let path = request.uri().path().to_owned();
    if path == "/shamir/v1/ws" && context.cfg.endpoints.ws {
        return super::routes::ws::handler::handle_ws(request, context, WsRoute::Native).await;
    }
    Ok(canned(
        StatusCode::NOT_FOUND,
        context.peer.tls,
        context.cfg.hsts,
    ))
}

pub(crate) fn unauthorized_body() -> Bytes {
    Bytes::from_static(b"\x81\xa5error\xacunauthorized")
}
pub(crate) fn auth_header(headers: &HeaderMap) -> AuthHeader<'_> {
    let mut values = headers.get_all(header::AUTHORIZATION).iter();
    match (values.next(), values.next()) {
        (None, _) => AuthHeader::Missing,
        (Some(v), None) => AuthHeader::Single(v.as_bytes()),
        _ => AuthHeader::Multiple,
    }
}
pub(crate) fn retry(
    status: StatusCode,
    seconds: u64,
    tls: bool,
    hsts: bool,
) -> Response<BoxBody<Bytes, std::convert::Infallible>> {
    let mut r = canned(status, tls, hsts);
    if let Ok(v) = http::HeaderValue::from_str(&seconds.to_string()) {
        r.headers_mut().insert(header::RETRY_AFTER, v);
    }
    r
}
pub(crate) fn gate_denial_response(
    refusal: crate::config::GateDenialResponse,
    tls: bool,
    hsts: bool,
) -> Response<BoxBody<Bytes, std::convert::Infallible>> {
    let mut response = response(refusal.status, refusal.body, tls, hsts, true);
    if refusal.status == StatusCode::INTERNAL_SERVER_ERROR {
        response
            .headers_mut()
            .insert(header::CONTENT_LENGTH, http::HeaderValue::from_static("0"));
    }
    response
}
pub(crate) fn peer(addr: std::net::SocketAddr, tls: bool, headers: &HeaderMap) -> PeerInfo {
    PeerInfo {
        addr,
        tls,
        forwarded_for: headers
            .get_all("x-forwarded-for")
            .iter()
            .map(|h| h.as_bytes().to_vec())
            .collect(),
    }
}
