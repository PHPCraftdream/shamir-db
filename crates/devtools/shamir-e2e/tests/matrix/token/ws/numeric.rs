//! Numeric body-codec legs over the TOKEN WebSocket (decode point T),
//! kept as a descendant of `token` so the private token fixture stays
//! private (`matrix/token/mod.rs` is byte-identical to base).
//!
//! API gap: the public client API cannot send a numeric body on this
//! channel. `TokenWsOptions` (`shamir-client`
//! `client/session/token/options.rs`) carries no `body_codec` field and
//! no `with_body_codec` builder — unlike `TokenHttpOptions` — and
//! `Client::connect_token_ws` always assembles the session with
//! `BodyCodec::Named`; the `body_codec` field on `Client` itself is
//! `pub(in crate::client)` and unreachable from tests. Adding the option
//! would be a client (production) change, which this round must not
//! make. The numeric frames are therefore built by hand with the
//! transport primitives the e2e crate already uses: `tokio::net`
//! `TcpStream`, the `RequestEnvelope` from `shamir-connect` (the exact
//! envelope the token loop parses), the typed `DbRequest`/`DbResponse`
//! wire codec, and hand-rolled RFC6455 masking — no new dependency.
//!
//! Wire shape note: the token WS writer STRIPS the four-byte length
//! prefix (`token_ws/framer.rs` `write_frame_prereserved` sends
//! `buf[4..]`), so every WS binary message on the wire is the UNPREFIXED
//! envelope. Keys `rid`/`res` are 3 characters → fixstr marker 0xa3;
//! `error` is 5 → 0xa5; `invalid_request` is 15 → 0xaf. All decoding of
//! replies goes through the existing envelope types
//! (`ResponseEnvelope`/`ErrorEnvelope`), never a hand parser.

use std::net::SocketAddr;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use shamir_client::{ApiToken, Client, TokenWsOptions};
use shamir_connect::common::envelope::{ErrorEnvelope, RequestEnvelope, ResponseEnvelope};
use shamir_connect::server::token::TokenMode;
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::wire::db_message::{DbRequest, DbResponse, CURRENT_QUERY_LANG_VERSION};
use shamir_test_diag::FlakeGuard;

use crate::common::{
    expected_full_row, full_row, roundtrip_batch, seed_numeric_key_batch, INVALID_NUMERIC,
    NAMED_PING, NAMED_PONG, NUM_PING, NUM_PONG, UNCLASSIFIABLE,
};
use crate::token::common::boot;

/// Bound for every await in this module: connect, every reply wait,
/// every close.
const AWAIT: Duration = Duration::from_secs(60);

// --- hand-rolled token WS client ---------------------------------------------

struct RawTokenWs {
    stream: TcpStream,
    sid: [u8; 32],
}

/// Dial the plain loopback HTTP listener, run the WebSocket upgrade by
/// hand, and read the binding frame. The token is issued with
/// `TokenChannels::Ws` (via `TokenFixture::issue_ws`) — a REST-only
/// token never reaches the codec.
async fn connect_token_ws_raw(addr: SocketAddr, token: &str) -> RawTokenWs {
    let mut stream = tokio::time::timeout(AWAIT, TcpStream::connect(addr))
        .await
        .expect("raw token ws connect timeout")
        .expect("raw token ws connect");
    // `Sec-WebSocket-Key` is base64 of 16 zero bytes — the server only
    // needs a well-formed 24-character key.
    let handshake = format!(
        "GET /shamir/v1/ws HTTP/1.1\r\n\
         Host: localhost\r\n\
         Authorization: Bearer {token}\r\n\
         Connection: Upgrade\r\n\
         Upgrade: websocket\r\n\
         Sec-WebSocket-Version: 13\r\n\
         Sec-WebSocket-Key: AAAAAAAAAAAAAAAAAAAAAA==\r\n\
         Sec-WebSocket-Protocol: shamir-v1\r\n\
         \r\n"
    );
    let head = tokio::time::timeout(AWAIT, async {
        stream
            .write_all(handshake.as_bytes())
            .await
            .expect("write ws handshake");
        read_http_head(&mut stream).await
    })
    .await
    .expect("ws handshake timeout");
    assert!(
        head.starts_with("HTTP/1.1 101"),
        "expected 101 switching protocols, got: {head}"
    );
    let binding = recv_frame(&mut stream).await;
    let sid = parse_binding(&binding);
    RawTokenWs { stream, sid }
}

impl RawTokenWs {
    /// Send one DB request body under one request id as a masked binary
    /// WebSocket frame carrying the request envelope.
    async fn send_request(&mut self, request_id: u32, req: &[u8]) {
        let envelope = RequestEnvelope::new(self.sid, Some(request_id), req.to_vec());
        let payload = envelope.to_msgpack().expect("envelope encode");
        let frame = client_frame(&payload);
        tokio::time::timeout(AWAIT, self.stream.write_all(&frame))
            .await
            .expect("ws send timeout")
            .expect("ws send");
    }

    /// Read the next reply's envelope bytes. The WS writer strips the
    /// four-byte length prefix, so this is the UNPREFIXED envelope —
    /// asserted byte for byte by the tests and decoded through the
    /// existing envelope types.
    async fn recv_envelope(&mut self) -> Vec<u8> {
        recv_frame(&mut self.stream).await
    }

    async fn close(mut self, guard: &FlakeGuard, phase: &str) {
        guard.mark(phase);
        // Six bytes: 0x88 (FIN|close), 0x80 (masked, len 0), four mask
        // bytes of zero. Recount (1): 6. Recount (2): 1 header + 1
        // length/mask byte + 4 mask = 6.
        let close_frame = [0x88, 0x80, 0, 0, 0, 0];
        debug_assert_eq!(close_frame.len(), 6, "close frame is six bytes");
        // Write AND shutdown inside ONE explicit timeout — the shutdown
        // is part of the bounded network window, never outside it.
        tokio::time::timeout(AWAIT, async {
            self.stream
                .write_all(&close_frame)
                .await
                .expect("write ws close frame");
            self.stream.shutdown().await.expect("shutdown ws stream");
        })
        .await
        .expect("token ws close timeout");
    }
}

/// Read HTTP/1.1 response head bytes until the `\r\n\r\n` terminator
/// (byte-at-a-time; tokio buffers the remainder, nothing is lost).
async fn read_http_head(stream: &mut TcpStream) -> String {
    let mut raw = Vec::new();
    let mut byte = [0u8; 1];
    loop {
        stream.read_exact(&mut byte).await.expect("read head");
        raw.push(byte[0]);
        if raw.len() >= 4 && raw[raw.len() - 4..] == *b"\r\n\r\n" {
            break;
        }
        assert!(raw.len() < 64 * 1024, "runaway HTTP head");
    }
    String::from_utf8_lossy(&raw).to_string()
}

/// One masked client-to-server binary frame. The mask is four zero
/// bytes (mask XOR 0 leaves the payload as written, so the bytes the
/// test put in are the bytes the server sniffs).
fn client_frame(payload: &[u8]) -> Vec<u8> {
    let mut frame = vec![0x82]; // FIN + binary
    let len = payload.len();
    if len <= 125 {
        frame.push(0x80 | len as u8);
    } else if len <= 65_535 {
        frame.push(0x80 | 126);
        frame.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        frame.push(0x80 | 127);
        frame.extend_from_slice(&(len as u64).to_be_bytes());
    }
    frame.extend_from_slice(&[0; 4]); // mask
    frame.extend_from_slice(payload);
    frame
}

/// Read one WS frame from the server (unmasked server-to-client) and
/// return the payload of the next BINARY frame.
async fn recv_frame(stream: &mut TcpStream) -> Vec<u8> {
    tokio::time::timeout(AWAIT, async {
        loop {
            let mut header = [0u8; 2];
            stream
                .read_exact(&mut header)
                .await
                .expect("read frame header");
            let opcode = header[0] & 0x0f;
            let masked = header[1] & 0x80 != 0;
            assert!(!masked, "server frames must not be masked");
            let short = (header[1] & 0x7f) as usize;
            let len = match short {
                126 => {
                    let mut ext = [0u8; 2];
                    stream.read_exact(&mut ext).await.expect("read len16");
                    u16::from_be_bytes(ext) as usize
                }
                127 => {
                    let mut ext = [0u8; 8];
                    stream.read_exact(&mut ext).await.expect("read len64");
                    usize::try_from(u64::from_be_bytes(ext)).expect("sane frame length")
                }
                other => other,
            };
            assert!(len <= 16 * 1024 * 1024, "frame exceeds the wire cap");
            let mut mask = [0u8; 4];
            if masked {
                stream.read_exact(&mut mask).await.expect("read mask");
            }
            let mut payload = vec![0u8; len];
            stream.read_exact(&mut payload).await.expect("read payload");
            if masked {
                for (index, byte) in payload.iter_mut().enumerate() {
                    *byte ^= mask[index % 4];
                }
            }
            if opcode == 0x2 {
                return payload;
            }
            // Ping/pong/other control frames are skipped; the test window
            // is far below any heartbeat interval.
        }
    })
    .await
    .expect("ws recv timeout")
}

/// Strict structural parse of the binding frame: fixmap3, "ok" true,
/// "sid" a 32-byte bin, "expires_at_ns" a uint64.
fn parse_binding(payload: &[u8]) -> [u8; 32] {
    assert_eq!(payload[0], 0x83, "binding is a 3-entry map");
    let mut cursor = 1;
    expect_key(payload, &mut cursor, b"ok", 0xa2);
    assert_eq!(payload[cursor], 0xc3, "ok: true");
    cursor += 1;
    expect_key(payload, &mut cursor, b"sid", 0xa3);
    assert_eq!(payload[cursor], 0xc4, "sid is a bin8");
    assert_eq!(payload[cursor + 1], 32, "sid is 32 bytes");
    let mut sid = [0u8; 32];
    sid.copy_from_slice(&payload[cursor + 2..cursor + 34]);
    cursor += 34;
    expect_key(payload, &mut cursor, b"expires_at_ns", 0xad);
    assert_eq!(payload[cursor], 0xcf, "expires_at_ns is uint64");
    cursor += 1;
    assert_eq!(cursor + 8, payload.len(), "binding has no trailing bytes");
    sid
}

fn expect_key(payload: &[u8], cursor: &mut usize, key: &[u8], str_marker: u8) {
    assert_eq!(
        payload[*cursor],
        str_marker,
        "key marker for {}",
        String::from_utf8_lossy(key)
    );
    *cursor += 1;
    assert_eq!(&payload[*cursor..*cursor + key.len()], key, "key name");
    *cursor += key.len();
}

// --- the legs ----------------------------------------------------------------

/// The exact success-envelope bytes for one request id and one body:
/// fixmap2(0x82) "rid"(0xa3 72 69 64) fixint "res"(0xa3 72 65 73)
/// bin8(len) + body.
///
/// Recount (1): 1 + 4 + 1 + 4 + 2 + N bytes. Recount (2): map header 1,
/// key `rid` 4 (0xa3 + 3 chars), rid 1, key `res` 4 (0xa3 + 3), bin
/// header 2, body N → 1+4+1+4+2+N.
fn success_envelope_bytes(rid: u8, body: &[u8]) -> Vec<u8> {
    let mut out = vec![
        0x82, 0xa3, b'r', b'i', b'd', rid, 0xa3, b'r', b'e', b's', 0xc4,
    ];
    assert!(body.len() < 256, "test bodies stay in bin8 range");
    out.push(body.len() as u8);
    out.extend_from_slice(body);
    assert_eq!(out.len(), 1 + 4 + 1 + 4 + 2 + body.len(), "recount");
    out
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn token_ws_numeric_ping_named_control_invalid_and_unclassifiable() {
    let guard = FlakeGuard::new("numeric token ws raw leg");
    let fixture = boot().await;
    guard.mark("boot done");

    // P1 fix: the WS leg uses a Ws-channel token (`issue_ws`); the
    // fixture's `read_write` token is REST-only and never reaches the
    // codec on this channel.
    let ws_token = tokio::time::timeout(
        AWAIT,
        fixture.issue_ws("numeric-ws-raw", TokenMode::ReadWrite, 3600),
    )
    .await
    .expect("issue ws token timeout");
    guard.mark("ws token issued");
    let mut raw = connect_token_ws_raw(fixture.plain, &ws_token).await;
    guard.mark("raw ws connected");

    // (i) numeric Ping: the request body is the single byte 0x00; the
    // UNPREFIXED reply envelope carries the numeric Pong (0x00) — 13
    // bytes total.
    raw.send_request(1, NUM_PING).await;
    let payload = raw.recv_envelope().await;
    assert_eq!(
        payload,
        success_envelope_bytes(1, NUM_PONG),
        "numeric ping reply envelope, byte for byte"
    );
    let envelope =
        ResponseEnvelope::from_msgpack(&payload).expect("numeric ping reply envelope decodes");
    assert_eq!(envelope.request_id, Some(1));
    assert_eq!(envelope.res, NUM_PONG, "inner reply is the numeric Pong");
    guard.mark("numeric ping done");

    // (ii) the named control: named Ping bytes in, `to_vec_named(Pong)`
    // bytes out — 23 bytes total.
    raw.send_request(2, NAMED_PING).await;
    let payload = raw.recv_envelope().await;
    assert_eq!(
        payload,
        success_envelope_bytes(2, NAMED_PONG),
        "named ping reply envelope, byte for byte"
    );
    let envelope =
        ResponseEnvelope::from_msgpack(&payload).expect("named ping reply envelope decodes");
    assert_eq!(envelope.request_id, Some(2));
    assert_eq!(envelope.res, NAMED_PONG, "inner reply is named Pong");
    guard.mark("named ping done");

    // (iii) strict-invalid numeric root {99: nil}: the outer
    // codec-neutral invalid_request envelope — the UNPREFIXED 28-byte
    // body (the WS writer strips the 4-byte length prefix). `rid` is a
    // 3-char key (0xa3), `error` a 5-char key (0xa5),
    // `invalid_request` is 15 bytes → fixstr marker 0xa0 | 15 = 0xaf.
    raw.send_request(3, INVALID_NUMERIC).await;
    let payload = raw.recv_envelope().await;
    let expected_error = crate::common::token_ws_error_body(3, "invalid_request");
    assert_eq!(payload.len(), 28, "unprefixed error envelope is 28 bytes");
    assert_eq!(
        payload, expected_error,
        "outer invalid_request envelope byte for byte"
    );
    // Recount (2), structural: 1 + 4 + 1 + 6 + 1 + 15 = 28.
    assert_eq!(
        payload.len(),
        1 + (1 + 3) + 1 + (1 + 5) + 1 + 15,
        "error envelope length recount"
    );
    let error = ErrorEnvelope::from_msgpack(&payload).expect("error envelope decodes");
    assert_eq!(error.request_id, Some(3));
    assert_eq!(error.error, "invalid_request");
    guard.mark("strict-invalid refusal done");

    // (iv) unclassifiable body (empty map): the same outer
    // invalid_request envelope.
    raw.send_request(4, UNCLASSIFIABLE).await;
    let payload = raw.recv_envelope().await;
    assert_eq!(
        payload,
        crate::common::token_ws_error_body(4, "invalid_request"),
        "outer invalid_request envelope byte for byte"
    );
    let error = ErrorEnvelope::from_msgpack(&payload).expect("error envelope decodes");
    assert_eq!(error.request_id, Some(4));
    assert_eq!(error.error, "invalid_request");
    guard.mark("unclassifiable refusal done");

    // The session is still usable: a following named Ping is answered.
    raw.send_request(5, NAMED_PING).await;
    let payload = raw.recv_envelope().await;
    assert_eq!(payload, success_envelope_bytes(5, NAMED_PONG));
    let envelope = ResponseEnvelope::from_msgpack(&payload).expect("post-refusal ping decodes");
    assert_eq!(envelope.request_id, Some(5));
    assert_eq!(envelope.res, NAMED_PONG);
    guard.mark("session still usable");

    raw.close(&guard, "closing raw ws").await;
    shutdown(fixture, &guard).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn token_ws_numeric_batch_matches_the_named_public_client_run() {
    let guard = FlakeGuard::new("numeric token ws batch leg");
    let fixture = boot().await;
    guard.mark("boot done");
    let ws_token = tokio::time::timeout(
        AWAIT,
        fixture.issue_ws("numeric-ws-batch", TokenMode::ReadWrite, 3600),
    )
    .await
    .expect("issue ws token timeout");
    // P1 fix: the named control is also a WS-channel token — the
    // fixture's `read_write` token is REST-only and would be refused on
    // this channel; the already-issued `ws_token` is reused here.
    let rest_token = ApiToken::new(ws_token.clone()).expect("well-formed token");
    let named = tokio::time::timeout(
        AWAIT,
        Client::connect_token_ws(TokenWsOptions::new(fixture.plain_endpoint(), rest_token)),
    )
    .await
    .expect("named public token ws connect timeout")
    .expect("named public token ws connect");
    guard.mark("clients ready");

    // Seed the fixed key with a DIFFERENT marker through the named
    // public client first: a no-op numeric write would leave the seed
    // row visible and fail the comparison. The NAMED round-trip control
    // below deliberately runs AFTER the numeric run, so the named
    // control never creates the numeric row for it.
    tokio::time::timeout(AWAIT, named.execute("default", seed_numeric_key_batch()))
        .await
        .expect("seed batch timeout")
        .expect("seed batch");
    guard.mark("seed row written");

    // (iii) the SAME batch, hand-encoded numeric through the raw frame
    // client: `wire_encode(DbRequest::Execute { .. })` in the envelope,
    // inner `res` decoded with the sniffing entry's strict decoder.
    let request = DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: "default".into(),
        batch: roundtrip_batch(),
    };
    let body = wire_encode(&request).expect("numeric encode of Execute");
    let mut raw = connect_token_ws_raw(fixture.plain, &ws_token).await;
    raw.send_request(1, &body).await;
    let payload = raw.recv_envelope().await;
    let envelope =
        ResponseEnvelope::from_msgpack(&payload).expect("numeric batch reply envelope decodes");
    assert_eq!(envelope.request_id, Some(1));
    let decoded = wire_decode::<DbResponse>(&envelope.res).expect("numeric reply decodes strictly");
    let DbResponse::Batch { response } = decoded else {
        panic!("expected Batch, got {decoded:?}")
    };
    let numeric_row = full_row(&response);
    assert_eq!(
        numeric_row,
        expected_full_row(),
        "raw numeric batch full row is exactly the expected k/marker/n row"
    );
    guard.mark("numeric batch done");

    // NAMED control: the same batch through the public client AFTER the
    // numeric run; the FULL row must match.
    let named_row = full_row(
        &tokio::time::timeout(AWAIT, named.execute("default", roundtrip_batch()))
            .await
            .expect("named batch timeout")
            .expect("named batch"),
    );
    guard.mark("named batch done");
    assert_eq!(numeric_row, named_row, "numeric rows equal named rows");
    guard.mark("full rows compared");

    raw.close(&guard, "closing raw ws").await;
    tokio::time::timeout(AWAIT, named.close())
        .await
        .expect("named close timeout");
    guard.mark("clients closed");
    shutdown(fixture, &guard).await;
}

/// Bound the fixture shutdown await like every other server await in
/// this module.
async fn shutdown(fixture: crate::token::common::TokenFixture, guard: &FlakeGuard) {
    guard.mark("shutting down");
    tokio::time::timeout(AWAIT, fixture.shutdown())
        .await
        .expect("fixture shutdown timeout");
    guard.mark("shutdown done");
}
