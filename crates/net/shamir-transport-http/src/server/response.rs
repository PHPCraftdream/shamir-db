use bytes::Bytes;
use http::{header, HeaderValue, Response, StatusCode};
use http_body_util::{combinators::BoxBody, Full};

pub(crate) fn response(
    status: StatusCode,
    body: Bytes,
    tls: bool,
    hsts: bool,
    close: bool,
) -> Response<BoxBody<Bytes, std::convert::Infallible>> {
    let mut response = Response::new(Full::new(body).map_err(|never| match never {}).boxed());
    *response.status_mut() = status;
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/msgpack"),
    );
    if tls && hsts {
        headers.insert(
            "strict-transport-security",
            HeaderValue::from_static("max-age=31536000"),
        );
    }
    if close {
        headers.insert(header::CONNECTION, HeaderValue::from_static("close"));
    }
    response
}

pub(crate) fn canned(
    status: StatusCode,
    tls: bool,
    hsts: bool,
) -> Response<BoxBody<Bytes, std::convert::Infallible>> {
    response(status, Bytes::new(), tls, hsts, true)
}
