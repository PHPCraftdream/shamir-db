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
use shamir_types::types::value::QueryValue;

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
    raw_rest_post_selected(addr, token, body, None).await
}

/// [`raw_rest_post`] with an optional `x-shamir-body-codec` selector
/// value: `Some("numeric")` exercises the complete-POST contradiction
/// case (a complete POST is sniffed from its body, never selected by
/// the header).
async fn raw_rest_post_selected(
    addr: SocketAddr,
    token: &str,
    body: &[u8],
    selector: Option<&str>,
) -> (u16, Vec<u8>) {
    let mut head = format!(
        "POST /shamir/v1/request HTTP/1.1\r\n\
         Host: localhost\r\n\
         Authorization: Bearer {token}\r\n\
         Content-Type: application/msgpack\r\n"
    );
    if let Some(value) = selector {
        head.push_str("x-shamir-body-codec: ");
        head.push_str(value);
        head.push_str("\r\n");
    }
    head.push_str(&format!(
        "Content-Length: {}\r\n\
         Connection: close\r\n\
         \r\n",
        body.len()
    ));
    raw_round_trip(addr, &head, body).await
}

/// Raw `GET /shamir/v1/ping` with an optional bodyless codec selector —
/// the byte tap for the bodyless decode point. `None` is exactly what a
/// stripping proxy leaves: the headerless GET, whose codec default is
/// Named and must stay Named.
async fn raw_rest_get(addr: SocketAddr, token: &str, selector: Option<&str>) -> (u16, Vec<u8>) {
    let mut head = format!(
        "GET /shamir/v1/ping HTTP/1.1\r\n\
         Host: localhost\r\n\
         Authorization: Bearer {token}\r\n"
    );
    if let Some(value) = selector {
        head.push_str("x-shamir-body-codec: ");
        head.push_str(value);
        head.push_str("\r\n");
    }
    head.push_str("Connection: close\r\n\r\n");
    raw_round_trip(addr, &head, &[]).await
}

async fn raw_round_trip(addr: SocketAddr, head: &str, body: &[u8]) -> (u16, Vec<u8>) {
    let mut stream = tokio::time::timeout(AWAIT, TcpStream::connect(addr))
        .await
        .expect("raw REST connect timeout")
        .expect("raw REST connect");
    let raw = tokio::time::timeout(AWAIT, async {
        stream
            .write_all(head.as_bytes())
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

// --- Frozen Section-A byte oracles (named read + numeric twin + denials) ---
//
// Provenance: every byte below is hand-derived from the named/numeric
// encoders of the CURRENT tree and recounted twice, the same method as
// `shamir_query_types::wire::codec::tests::derive::converted::roots_side::
// execute_oracle_tests.rs` — whose grammar facts and `SELECT_ALL_*` /
// `LIMITS_*` fragments are copied verbatim from there (those consts live in
// that crate's test module and are not public). Nothing is derived with a
// serializer at runtime; each assembled frame carries an `assert_eq!` on
// its hand-counted total length.

/// fixstr marker + ASCII payload (every string here is < 32 chars).
fn fixstr(value: &str) -> Vec<u8> {
    assert!(value.len() < 32, "fixstr helper bounds");
    let mut out = Vec::with_capacity(1 + value.len());
    out.push(0xa0 | value.len() as u8);
    out.extend_from_slice(value.as_bytes());
    out
}

/// Substring search (the reply frame carries variable fields — timings,
/// stats — around the frozen fragments, so the oracle asserts CONTAINED
/// frozen bytes, never a whole frame).
fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

/// Named `Select::all()` = `{items:[{"type":"all"}],distinct:false}`.
/// Copied verbatim from `execute_oracle_tests.rs` (28 bytes).
const SELECT_ALL_NAMED: &[u8] = &[
    0x82, 0xa5, b'i', b't', b'e', b'm', b's', 0x91, 0x81, 0xa4, b't', b'y', b'p', b'e', 0xa3, b'a',
    b'l', b'l', 0xa8, b'd', b'i', b's', b't', b'i', b'n', b'c', b't', 0xc2,
];

/// Numeric `Select::all()` = `{0: [0x00], 1: false}` (6 bytes).
const SELECT_ALL_NUMERIC: &[u8] = &[0x82, 0x00, 0x91, 0x00, 0x01, 0xc2];

/// Named `BatchLimits::default()` — ten string-keyed fields (195 bytes).
/// Copied verbatim from `execute_oracle_tests.rs`.
const LIMITS_NAMED: &[u8] = &[
    0x8a, //
    0xab, b'm', b'a', b'x', b'_', b'q', b'u', b'e', b'r', b'i', b'e', b's', 0x32, //
    0xb4, b'm', b'a', b'x', b'_', b'd', b'e', b'p', b'e', b'n', b'd', b'e', b'n', b'c', b'y', b'_',
    b'd', b'e', b'p', b't', b'h', 0x0a, //
    0xb7, b'm', b'a', b'x', b'_', b'e', b'x', b'e', b'c', b'u', b't', b'i', b'o', b'n', b'_', b't',
    b'i', b'm', b'e', b'_', b's', b'e', b'c', b's', 0x1e, //
    0xaf, b'm', b'a', b'x', b'_', b'r', b'e', b's', b'u', b'l', b't', b'_', b's', b'i', b'z', b'e',
    0xce, 0x00, 0xa0, 0x00, 0x00, //
    0xb1, b'm', b'a', b'x', b'_', b'n', b'e', b's', b't', b'i', b'n', b'g', b'_', b'd', b'e', b'p',
    b't', b'h', 0x04, //
    0xae, b'm', b'a', b'x', b'_', b'i', b't', b'e', b'r', b'a', b't', b'i', b'o', b'n', b's', 0xcd,
    0x03, 0xe8, //
    0xb1, b'm', b'a', b'x', b'_', b't', b'o', b't', b'a', b'l', b'_', b'q', b'u', b'e', b'r', b'i',
    b'e', b's', 0xcd, 0x27, 0x10, //
    0xae, b'm', b'a', b'x', b'_', b't', b'o', b't', b'a', b'l', b'_', b'w', b'o', b'r', b'k', 0xce,
    0x00, 0x0f, 0x42, 0x40, //
    0xad, b'm', b'a', b'x', b'_', b'p', b'a', b'g', b'e', b'_', b's', b'i', b'z', b'e', 0xce, 0x00,
    0x01, 0x86, 0xa0, //
    0xaa, b'm', b'a', b'x', b'_', b'o', b'f', b'f', b's', b'e', b't', 0xce, 0x00, 0x0f, 0x42, 0x40,
];

/// Numeric `BatchLimits::default()` — ten id-keyed fields (41 bytes).
/// Copied verbatim from `execute_oracle_tests.rs`.
const LIMITS_NUMERIC: &[u8] = &[
    0x8a, //
    0x00, 0x32, //
    0x01, 0x0a, //
    0x02, 0x1e, //
    0x03, 0xce, 0x00, 0xa0, 0x00, 0x00, //
    0x04, 0x04, //
    0x05, 0xcd, 0x03, 0xe8, //
    0x06, 0xcd, 0x27, 0x10, //
    0x07, 0xce, 0x00, 0x0f, 0x42, 0x40, //
    0x08, 0xce, 0x00, 0x01, 0x86, 0xa0, //
    0x09, 0xce, 0x00, 0x0f, 0x42, 0x40,
];

/// Named `Filter::Eq {field: ["k"], value: String("e2e")}` — the legacy
/// `{"op":"eq","field":[...],"value":...}` map. Recount: 1 + (3+3) + (6+3)
/// + (6+4) = 26 bytes.
const FILTER_EQ_K_E2E_NAMED: &[u8] = &[
    0x83, 0xa2, b'o', b'p', 0xa2, b'e', b'q', 0xa5, b'f', b'i', b'e', b'l', b'd', 0x91, 0xa1, b'k',
    0xa5, b'v', b'a', b'l', b'u', b'e', 0xa3, b'e', b'2', b'e',
];

/// Numeric `Filter::Eq {field: ["k"], value: String("e2e")}` —
/// `{0: {0: ["k"], 1: {5: "e2e"}}}`. Recount: 1+1+1 + 3 + 7 = 13 bytes.
const FILTER_EQ_K_E2E_NUMERIC: &[u8] = &[
    0x81, 0x00, 0x82, 0x00, 0x91, 0xa1, b'k', 0x01, 0x81, 0x05, 0xa3, b'e', b'2', b'e',
];

/// The seeded record as a named QueryValue map: `{"k":"e2e",
/// "marker":"numeric-seed","n":0}` in the seed doc's write order (a fresh
/// row stores the writer's field order; the MERGE upsert keeps it).
/// Recount: 1 + (2+4) + (7+13) + (2+1) = 30 bytes.
fn seed_record_named() -> Vec<u8> {
    let mut out = Vec::with_capacity(30);
    out.push(0x83);
    out.extend_from_slice(&[0xa1, b'k', 0xa3, b'e', b'2', b'e']);
    out.extend_from_slice(&[0xa6, b'm', b'a', b'r', b'k', b'e', b'r', 0xac]);
    out.extend_from_slice(b"numeric-seed");
    out.extend_from_slice(&[0xa1, b'n', 0x00]);
    assert_eq!(out.len(), 30, "seed record literal recount");
    out
}

/// The frozen record context in the reply: alias `"rd"` opening the
/// `results` map, `QueryResult {records: [<record>], stats: {` — the
/// assertion STOPS at the `stats` key: `index_used`, `records_scanned`
/// and `execution_time_us` genuinely vary (scan state, wall clock), so
/// freezing them would freeze noise. Recount: 3 + 1 + 8 + 1 + 30 + 6 = 49.
fn named_result_prefix(record: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(7 + record.len() + 12);
    out.extend_from_slice(&[0xa2, b'r', b'd', 0x82, 0xa7]);
    out.extend_from_slice(b"records");
    out.push(0x91);
    out.extend_from_slice(record);
    out.push(0xa5);
    out.extend_from_slice(b"stats");
    assert_eq!(out.len(), 7 + record.len() + 12, "result prefix recount");
    out
}

/// One named Execute frame: root `{"op":"execute","query_version":4,
/// "db":"default","batch": {..., "queries": {<alias>: <entry>}, ...}}` —
/// grammar facts per `execute_oracle_tests.rs` (internally tagged root,
/// six always-written batch fields: id/transactional/queries/return_all/
/// limits/result_encoding). Read frame: 44 + 33 + 94 + 235 = 406; write
/// frame: 44 + 33 + 66 + 235 = 378.
fn named_execute_frame(alias: &[u8], entry: &[u8], expected_len: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(expected_len);
    out.push(0x84);
    out.extend_from_slice(&fixstr("op"));
    out.extend_from_slice(&fixstr("execute"));
    out.extend_from_slice(&fixstr("query_version"));
    out.push(0x04);
    out.extend_from_slice(&fixstr("db"));
    out.extend_from_slice(&fixstr("default"));
    out.extend_from_slice(&fixstr("batch"));
    // batch head: {"id": "r", "transactional": false, "queries": {alias:
    out.push(0x86);
    out.extend_from_slice(&fixstr("id"));
    out.extend_from_slice(&fixstr("r"));
    out.extend_from_slice(&fixstr("transactional"));
    out.push(0xc2);
    out.extend_from_slice(&fixstr("queries"));
    out.push(0x81);
    out.extend_from_slice(alias);
    out.extend_from_slice(entry);
    // batch tail: "return_all": true, "limits": ..., "result_encoding":
    // "name"} — 12 + 202 + 21 = 235 bytes.
    out.extend_from_slice(&fixstr("return_all"));
    out.push(0xc3);
    out.extend_from_slice(&fixstr("limits"));
    out.extend_from_slice(LIMITS_NAMED);
    out.extend_from_slice(&fixstr("result_encoding"));
    out.extend_from_slice(&fixstr("name"));
    assert_eq!(out.len(), expected_len, "named frame literal recount");
    out
}

/// Named read entry: flatten(ReadQuery {from: "items", select: all,
/// where: Eq(k == "e2e")}) + `"return_result": true`. Recount: 1 + 11
/// + 35 + 32 + 15 = 94 bytes.
fn named_read_entry() -> Vec<u8> {
    let mut out = Vec::with_capacity(94);
    out.push(0x84);
    out.extend_from_slice(&fixstr("from"));
    out.extend_from_slice(&fixstr("items"));
    out.extend_from_slice(&fixstr("select"));
    out.extend_from_slice(SELECT_ALL_NAMED);
    out.extend_from_slice(&fixstr("where"));
    out.extend_from_slice(FILTER_EQ_K_E2E_NAMED);
    out.extend_from_slice(&fixstr("return_result"));
    out.push(0xc3);
    assert_eq!(out.len(), 94, "named read entry recount");
    out
}

/// The denial record: `{"k":"e2e","marker":"denial","n":1}` in write
/// order. Recount: 1 + (2+4) + (7+7) + (2+1) = 24 bytes.
fn denial_record_named() -> Vec<u8> {
    let mut out = Vec::with_capacity(24);
    out.push(0x83);
    out.extend_from_slice(&[0xa1, b'k', 0xa3, b'e', b'2', b'e']);
    out.extend_from_slice(&[0xa6, b'm', b'a', b'r', b'k', b'e', b'r', 0xa6]);
    out.extend_from_slice(b"denial");
    out.extend_from_slice(&[0xa1, b'n', 0x01]);
    assert_eq!(out.len(), 24, "denial record literal recount");
    out
}

/// Named insert entry: flatten(InsertOp {insert_into: "items",
/// values: [<denial record>]}) + `"return_result": true`. Recount:
/// 1 + (12+6) + (7+1+24) + 15 = 66 bytes.
fn named_insert_entry() -> Vec<u8> {
    let mut out = Vec::with_capacity(66);
    out.push(0x83);
    out.extend_from_slice(&fixstr("insert_into"));
    out.extend_from_slice(&fixstr("items"));
    out.extend_from_slice(&fixstr("values"));
    out.push(0x91);
    out.extend_from_slice(&denial_record_named());
    out.extend_from_slice(&fixstr("return_result"));
    out.push(0xc3);
    assert_eq!(out.len(), 66, "named insert entry recount");
    out
}

/// The frozen named, permitted Execute READ (`alias "rd"`, string batch
/// id "r", nested `where` filter, string data only) — 406 bytes.
fn frozen_named_read() -> Vec<u8> {
    named_execute_frame(&[0xa2, b'r', b'd'], &named_read_entry(), 406)
}

/// The frozen named write used ONLY as a fixed denial control — the
/// insert twin of the same frame shape, 378 bytes.
fn frozen_named_write() -> Vec<u8> {
    named_execute_frame(&[0xa2, b'w', b'r'], &named_insert_entry(), 378)
}

/// One numeric Execute frame: root `{2: {0: 4, 1: "default", 2: batch}}`,
/// batch ids 0/2/7/8/10/12 (id "r", transactional false, queries, return_all
/// true, limits, result_encoding 0). Read frame: 2 + 13 + 11 + 32 + 46 = 104;
/// write frame: 2 + 13 + 11 + 37 + 46 = 109.
fn numeric_execute_frame(alias: &[u8], entry: &[u8], expected_len: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(expected_len);
    out.extend_from_slice(&[0x81, 0x02, 0x83, 0x00, 0x04, 0x01]);
    out.extend_from_slice(&fixstr("default"));
    out.push(0x02);
    out.extend_from_slice(&[0x86, 0x00]);
    out.extend_from_slice(&fixstr("r"));
    out.extend_from_slice(&[0x02, 0xc2, 0x07, 0x81]);
    out.extend_from_slice(alias);
    out.extend_from_slice(entry);
    out.extend_from_slice(&[0x08, 0xc3, 0x0a]);
    out.extend_from_slice(LIMITS_NUMERIC);
    out.extend_from_slice(&[0x0c, 0x00]);
    assert_eq!(out.len(), expected_len, "numeric frame literal recount");
    out
}

/// Numeric read entry: `{0: {id 0: ReadQuery{0: "items", 1: select,
/// 2: where}}, 1: true}` — ReadQuery keys {0,1,2}. Recount: 2 + 2 + 6
/// + 1 + 6 + 1 + 13 + 1 = 32 bytes.
fn numeric_read_entry() -> Vec<u8> {
    let mut out = Vec::with_capacity(32);
    out.extend_from_slice(&[0x82, 0x00, 0x83, 0x00]);
    out.extend_from_slice(&fixstr("items"));
    out.push(0x01);
    out.extend_from_slice(SELECT_ALL_NUMERIC);
    out.push(0x02);
    out.extend_from_slice(FILTER_EQ_K_E2E_NUMERIC);
    out.push(0x01);
    assert_eq!(out.len(), 32, "numeric read entry recount");
    out
}

/// Numeric insert entry: `{0: {id 1: InsertOp{0: "items", 1: [record]}},
/// 1: true}` — InsertOp keys {0,1}. Recount: 2 + (1+7) + (1+1+24) + 1 = 37.
fn numeric_insert_entry() -> Vec<u8> {
    let mut out = Vec::with_capacity(37);
    out.extend_from_slice(&[0x82, 0x01, 0x82, 0x00]);
    out.extend_from_slice(&fixstr("items"));
    out.push(0x01);
    out.push(0x91);
    out.extend_from_slice(&denial_record_named());
    out.push(0x01);
    assert_eq!(out.len(), 37, "numeric insert entry recount");
    out
}

/// The frozen numeric twin of the read (numeric ids only, same alias/id
/// data) — 104 bytes.
fn frozen_numeric_read() -> Vec<u8> {
    numeric_execute_frame(&[0xa2, b'r', b'd'], &numeric_read_entry(), 104)
}

/// The frozen numeric write used ONLY as a denial control — 109 bytes.
fn frozen_numeric_write() -> Vec<u8> {
    numeric_execute_frame(&[0xa2, b'w', b'r'], &numeric_insert_entry(), 109)
}

/// Named `DbResponse::Error {code: <code>, message: <code>}` — the
/// REST refusal shape (`Self::error` writes code == message). Recount
/// for a 15-char code: 1 + 5 + 6 + 5 + 16 + 8 + 16 = 57 bytes (same
/// shape as `common::named_error_invalid_request`).
fn named_error_bytes(code: &str) -> Vec<u8> {
    assert_eq!(code.len(), 15, "recount assumes a fixstr16 payload");
    let mut out = Vec::with_capacity(57);
    out.push(0x83);
    out.extend_from_slice(&fixstr("kind"));
    out.extend_from_slice(&fixstr("error"));
    out.extend_from_slice(&fixstr("code"));
    out.push(0xaf);
    out.extend_from_slice(code.as_bytes());
    out.extend_from_slice(&fixstr("message"));
    out.push(0xaf);
    out.extend_from_slice(code.as_bytes());
    assert_eq!(out.len(), 57, "named error literal recount");
    out
}

/// The expected seeded row, built typed (map equality is
/// order-insensitive).
fn expected_seed_row() -> QueryValue {
    let mut map = QueryValue::Map(Default::default());
    let QueryValue::Map(m) = &mut map else {
        unreachable!()
    };
    m.insert("k".to_string(), QueryValue::Str("e2e".to_string()));
    m.insert(
        "marker".to_string(),
        QueryValue::Str("numeric-seed".to_string()),
    );
    m.insert("n".to_string(), QueryValue::Int(0));
    map
}

/// SECTION-A REST fixture: seed the fixed key via the query BUILDER over
/// the public numeric client, then assert the frozen named read request
/// against the real REST handler byte for byte (the reply's frozen
/// record context), and the numeric twin via strict numeric decode and
/// the typed row. Variable time/stats are isolated: the named oracle
/// stops at the `stats` key and is asserted as CONTAINED bytes.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn rest_frozen_named_execute_read_and_numeric_twin_match_frozen_bytes() {
    let guard = FlakeGuard::new("numeric token rest frozen read oracle");
    let fixture = boot().await;
    guard.mark("boot done");
    let numeric = numeric_client(&fixture, &fixture.read_write).await;
    tokio::time::timeout(AWAIT, numeric.execute("default", seed_numeric_key_batch()))
        .await
        .expect("seed batch timeout")
        .expect("seed batch");
    guard.mark("seed row written");

    let record = seed_record_named();
    let prefix = named_result_prefix(&record);

    // Named frozen read: 200 and the frozen record context in the reply.
    let (status, body) =
        raw_rest_post(fixture.plain, &fixture.read_write, &frozen_named_read()).await;
    assert_eq!(status, 200, "named frozen read admitted");
    assert!(
        contains_bytes(&body, &prefix),
        "named reply carries the frozen alias/records/record/stats context"
    );
    guard.mark("named read oracle done");

    // Numeric twin: same read, numeric ids; the record VALUE encoding is
    // codec-independent (Direct serializes as its value in both), so the
    // same frozen record bytes must appear, and the strict numeric decode
    // must yield exactly the expected typed row.
    let (status, body) =
        raw_rest_post(fixture.plain, &fixture.read_write, &frozen_numeric_read()).await;
    assert_eq!(status, 200, "numeric frozen read admitted");
    assert!(
        contains_bytes(&body, &record),
        "numeric reply record is the same frozen value encoding"
    );
    let decoded = wire_decode::<DbResponse>(&body).expect("numeric read reply decodes strictly");
    match decoded {
        DbResponse::Batch { response } => {
            let rd = response.results.get("rd").expect("rd alias");
            assert_eq!(rd.records.len(), 1, "filter leaves exactly the seed row");
            assert_eq!(
                rd.records[0].as_value().into_owned(),
                expected_seed_row(),
                "typed row of the numeric twin"
            );
        }
        other => panic!("expected Batch, got {other:?}"),
    }
    guard.mark("numeric twin done");

    tokio::time::timeout(AWAIT, numeric.close())
        .await
        .expect("numeric close timeout");
    shutdown(fixture, &guard).await;
}

/// Fixed denial controls: the frozen WRITE frames through the read-only
/// token. Named -> HTTP 403 with the FROZEN named error bytes (code ==
/// message == "token_read_only"); numeric twin -> 403 with a strictly
/// decoded numeric Error of the same code. A denial that drifts in code,
/// message or codec breaks this.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn rest_fixed_denial_controls_named_bytes_and_numeric_twin() {
    let guard = FlakeGuard::new("numeric token rest denial controls");
    let fixture = boot().await;
    guard.mark("boot done");

    let (status, body) =
        raw_rest_post(fixture.plain, &fixture.read_only, &frozen_named_write()).await;
    assert_eq!(status, 403, "named write denied for a read-only token");
    assert_eq!(
        body,
        named_error_bytes("token_read_only"),
        "named denial bytes byte for byte"
    );
    guard.mark("named denial done");

    let (status, body) =
        raw_rest_post(fixture.plain, &fixture.read_only, &frozen_numeric_write()).await;
    assert_eq!(status, 403, "numeric write denied for a read-only token");
    let decoded = wire_decode::<DbResponse>(&body).expect("numeric denial body decodes strictly");
    match decoded {
        DbResponse::Error { code, message } => {
            assert_eq!(code, "token_read_only");
            assert_eq!(message, "token_read_only");
        }
        other => panic!("expected Error, got {other:?}"),
    }
    guard.mark("numeric denial done");
    shutdown(fixture, &guard).await;
}

/// Bodyless selector, end to end over the REAL REST handler: the raw
/// headerless GET (what a stripping proxy leaves) returns the named Pong
/// bytes; the numeric selector returns the single numeric Pong byte. A
/// complete POST never obeys the selector — a contradictory
/// `x-shamir-body-codec: numeric` over the NAMED Ping body is sniffed
/// from the body and answered named (the consistent numeric control
/// stays numeric). Legacy status-only ping semantics are unchanged.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn rest_bodyless_selector_picks_pong_bytes_and_complete_post_wins() {
    let guard = FlakeGuard::new("numeric token rest bodyless selector");
    let fixture = boot().await;
    guard.mark("boot done");

    let (status, body) = raw_rest_get(fixture.plain, &fixture.read_write, None).await;
    assert_eq!(status, 200, "stripped-selector GET accepted");
    assert_eq!(body, NAMED_PONG, "stripped selector defaults to Named");
    guard.mark("stripped GET done");

    let (status, body) = raw_rest_get(fixture.plain, &fixture.read_write, Some("numeric")).await;
    assert_eq!(status, 200, "numeric-selector GET accepted");
    assert_eq!(body, NUM_PONG, "numeric selector returns the numeric Pong");
    guard.mark("numeric GET done");

    let (status, body) = raw_rest_post_selected(
        fixture.plain,
        &fixture.read_write,
        NAMED_PING,
        Some("numeric"),
    )
    .await;
    assert_eq!(status, 200, "contradictory POST accepted");
    assert_eq!(
        body, NAMED_PONG,
        "the complete POST body wins over a contradictory selector"
    );
    guard.mark("contradictory POST done");

    let (status, body) = raw_rest_post_selected(
        fixture.plain,
        &fixture.read_write,
        NUM_PING,
        Some("numeric"),
    )
    .await;
    assert_eq!(status, 200, "consistent numeric POST accepted");
    assert_eq!(body, NUM_PONG, "consistent selector keeps the numeric Pong");
    guard.mark("consistent POST done");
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
