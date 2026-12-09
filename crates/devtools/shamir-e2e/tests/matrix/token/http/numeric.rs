//! Numeric body-codec legs over TOKEN REST (decode point R), kept as a
//! descendant of `token` so the private token fixture stays private
//! (`matrix/token/mod.rs` is byte-identical to base; no visibility is
//! widened).
//!
//! Coverage distinction: the raw HTTP POST below is RAW-SERVER wire
//! proof — the request body on the wire is exactly the bytes this test
//! chooses, and the reply body bytes are asserted. The public-client
//! batch leg is PUBLIC-CLIENT coverage; note `TokenHttpClient::ping()`
//! is GET `/ping` and is therefore NOT wire proof for the POST body —
//! only the raw POST below proves the POST path.

use std::net::SocketAddr;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use shamir_client::{BodyCodec, TokenHttpClient, TokenHttpOptions};
use shamir_query_types::wire::codec::wire_decode;
use shamir_query_types::wire::db_message::{DbRequest, DbResponse};
use shamir_query_types::wire::preflight::{sniff_root, BodyCodec as SniffCodec};
use shamir_test_diag::FlakeGuard;

use crate::common::{
    expected_full_row, full_row, named_error_invalid_request, roundtrip_batch,
    seed_numeric_key_batch, INVALID_NUMERIC, NAMED_PING, NAMED_PONG, NUM_PING, NUM_PONG,
    UNCLASSIFIABLE,
};
use crate::token::common::{boot, TokenFixture};

/// Bound for every typed-client await in this module.
const AWAIT: Duration = Duration::from_secs(60);

/// POST one raw body to `/shamir/v1/request` with a bearer token and
/// `Content-Type: application/msgpack`, and return `(status, body)`.
/// This is the byte tap for the REST decode point: the request body on
/// the wire is exactly `body`.
async fn raw_rest_post(addr: SocketAddr, token: &str, body: &[u8]) -> (u16, Vec<u8>) {
    let mut stream = tokio::time::timeout(AWAIT, TcpStream::connect(addr))
        .await
        .expect("raw REST connect timeout")
        .expect("raw REST connect");
    let request = format!(
        "POST /shamir/v1/request HTTP/1.1\r\n\
         Host: localhost\r\n\
         Authorization: Bearer {token}\r\n\
         Content-Type: application/msgpack\r\n\
         Content-Length: {}\r\n\
         Connection: close\r\n\
         \r\n",
        body.len()
    );
    let raw = tokio::time::timeout(AWAIT, async {
        stream
            .write_all(request.as_bytes())
            .await
            .expect("write request head");
        stream.write_all(body).await.expect("write request body");
        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).await.expect("read response");
        raw
    })
    .await
    .expect("raw REST round trip timeout");
    parse_response(raw)
}

fn parse_response(raw: Vec<u8>) -> (u16, Vec<u8>) {
    let split = b"\r\n\r\n";
    let pos = raw
        .windows(split.len())
        .position(|window| window == split)
        .expect("HTTP head terminator");
    let head = String::from_utf8_lossy(&raw[..pos]).to_string();
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .expect("HTTP status line");
    (status, raw[pos + split.len()..].to_vec())
}

async fn numeric_client(fixture: &TokenFixture, token: &str) -> TokenHttpClient {
    let token = shamir_client::ApiToken::new(token).expect("well-formed token");
    let options =
        TokenHttpOptions::new(fixture.plain_endpoint(), token).with_body_codec(BodyCodec::Numeric);
    tokio::time::timeout(AWAIT, TokenHttpClient::connect(options))
        .await
        .expect("numeric REST connect timeout")
        .expect("numeric REST connect")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn rest_numeric_ping_reaches_the_wire_as_numeric_and_replies_numeric_bytes() {
    let guard = FlakeGuard::new("numeric token rest raw wire leg");
    let fixture = boot().await;
    guard.mark("boot done");

    // (i) numeric Ping: the single byte 0x00 on the wire, the numeric
    // Pong (0x00) back.
    let (status, body) = raw_rest_post(fixture.plain, &fixture.read_write, NUM_PING).await;
    assert_eq!(status, 200, "numeric ping accepted");
    assert_eq!(body, NUM_PONG, "reply is the single numeric Pong byte");
    guard.mark("numeric ping done");

    // (ii) the named control: the named Ping bytes in, the named Pong
    // bytes out — byte for byte.
    let (status, body) = raw_rest_post(fixture.plain, &fixture.read_write, NAMED_PING).await;
    assert_eq!(status, 200, "named ping control accepted");
    assert_eq!(
        body, NAMED_PONG,
        "named reply is to_vec_named(Pong) byte for byte"
    );
    guard.mark("named ping done");

    shutdown(fixture, &guard).await;
}

/// TYPED control legs through the public `TokenHttpClient::request`:
/// `DbRequest::Ping` under the numeric codec and under the named codec
/// must both decode to `DbResponse::Pong`. Distinct from the raw POST
/// above (raw-server wire proof) and from `ping()` (the GET `/ping`
/// route, which carries no body and proves nothing about the POST
/// decode point). Every await is explicitly bounded.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn rest_typed_ping_controls_return_pong_under_both_codecs() {
    let guard = FlakeGuard::new("numeric token rest typed ping controls");
    let fixture = boot().await;
    guard.mark("boot done");
    let numeric = numeric_client(&fixture, &fixture.read_write).await;
    let named = tokio::time::timeout(AWAIT, fixture.connect_plain(&fixture.read_write))
        .await
        .expect("named REST connect timeout");
    guard.mark("clients connected");

    let pong = tokio::time::timeout(AWAIT, numeric.request(&DbRequest::Ping))
        .await
        .expect("numeric typed ping timeout")
        .expect("numeric typed ping request");
    assert!(
        matches!(pong, DbResponse::Pong),
        "numeric codec returns typed Pong, got {pong:?}"
    );
    guard.mark("numeric typed ping done");
    let pong = tokio::time::timeout(AWAIT, named.request(&DbRequest::Ping))
        .await
        .expect("named typed ping timeout")
        .expect("named typed ping request");
    assert!(
        matches!(pong, DbResponse::Pong),
        "named codec returns typed Pong, got {pong:?}"
    );
    guard.mark("named typed ping done");

    tokio::time::timeout(AWAIT, numeric.close())
        .await
        .expect("numeric close timeout");
    tokio::time::timeout(AWAIT, named.close())
        .await
        .expect("named close timeout");
    shutdown(fixture, &guard).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn rest_numeric_public_client_batch_matches_the_named_run() {
    let guard = FlakeGuard::new("numeric token rest public-client leg");
    let fixture = boot().await;
    guard.mark("boot done");
    let numeric = numeric_client(&fixture, &fixture.read_write).await;
    let named = tokio::time::timeout(AWAIT, fixture.connect_plain(&fixture.read_write))
        .await
        .expect("named REST connect timeout");
    guard.mark("clients connected");

    // Seed the fixed key with a DIFFERENT marker first: a no-op numeric
    // write would leave the seed row visible and the comparison would
    // fail. The named run below runs AFTER the numeric run, so the named
    // control never creates the numeric row for it.
    tokio::time::timeout(AWAIT, numeric.execute("default", seed_numeric_key_batch()))
        .await
        .expect("seed batch timeout")
        .expect("seed batch");
    guard.mark("seed row written");

    // (iii) the SAME batch under both codecs; equal FULL rows.
    let numeric_row = full_row(
        &tokio::time::timeout(AWAIT, numeric.execute("default", roundtrip_batch()))
            .await
            .expect("numeric batch timeout")
            .expect("numeric batch"),
    );
    guard.mark("numeric batch done");
    let named_row = full_row(
        &tokio::time::timeout(AWAIT, named.execute("default", roundtrip_batch()))
            .await
            .expect("named batch timeout")
            .expect("named batch"),
    );
    guard.mark("named batch done");
    assert_eq!(
        numeric_row, named_row,
        "numeric rows equal named rows (whole typed row)"
    );
    assert_eq!(
        numeric_row,
        expected_full_row(),
        "full row is exactly the expected k/marker/n row"
    );
    guard.mark("full rows compared");

    tokio::time::timeout(AWAIT, numeric.close())
        .await
        .expect("numeric close timeout");
    tokio::time::timeout(AWAIT, named.close())
        .await
        .expect("named close timeout");
    guard.mark("clients closed");
    shutdown(fixture, &guard).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn rest_strict_invalid_numeric_body_is_400_in_the_numeric_codec() {
    let guard = FlakeGuard::new("numeric token rest strict-invalid leg");
    let fixture = boot().await;
    guard.mark("boot done");
    // (iv) strict-invalid numeric root {99: nil}: HTTP 400, and the
    // error body is written in the codec of the failed path (numeric).
    let (status, body) = raw_rest_post(fixture.plain, &fixture.read_write, INVALID_NUMERIC).await;
    assert_eq!(status, 400, "strict-invalid numeric body is a bad request");
    assert_eq!(
        sniff_root(&body),
        Ok(SniffCodec::Numeric),
        "error body is numeric-classified"
    );
    let decoded = wire_decode::<DbResponse>(&body).expect("numeric error body decodes strictly");
    match decoded {
        DbResponse::Error { code, message } => {
            assert_eq!(code, "invalid_request");
            assert_eq!(message, "invalid_request");
        }
        other => panic!("expected Error, got {other:?}"),
    }
    guard.mark("refusal asserted");
    shutdown(fixture, &guard).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn rest_unclassifiable_body_is_400_named_byte_for_byte() {
    let guard = FlakeGuard::new("numeric token rest unclassifiable leg");
    let fixture = boot().await;
    guard.mark("boot done");
    // (iv) unclassifiable body (empty map): HTTP 400 with the named
    // error body, byte for byte (57 bytes — see the derivation in
    // `crate::common::named_error_invalid_request`).
    let (status, body) = raw_rest_post(fixture.plain, &fixture.read_write, UNCLASSIFIABLE).await;
    assert_eq!(status, 400, "unclassifiable body is a bad request");
    assert_eq!(
        body,
        named_error_invalid_request(),
        "named error body byte for byte"
    );
    guard.mark("refusal asserted");
    shutdown(fixture, &guard).await;
}

/// Bound the fixture shutdown await like every other server await in
/// this module.
async fn shutdown(fixture: TokenFixture, guard: &FlakeGuard) {
    guard.mark("shutting down");
    tokio::time::timeout(AWAIT, fixture.shutdown())
        .await
        .expect("fixture shutdown timeout");
    guard.mark("shutdown done");
}
