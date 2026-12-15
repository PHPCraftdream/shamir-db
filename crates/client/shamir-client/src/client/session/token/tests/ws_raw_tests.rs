//! `WsByteStream` in Raw mode over two in-memory `WebSocketStream`s.

use std::io::ErrorKind;
use std::sync::Arc;
use std::time::Duration;

use futures::{SinkExt, StreamExt};
use shamir_collections::TMap;
use shamir_connect::server::token::{encode_token, generate_token_parts};
use shamir_query_types::wire::preflight::BodyCodec;
use shamir_query_types::wire::{DbRequest, DbResponse};
use tokio::io::{duplex, AsyncReadExt, AsyncWriteExt, DuplexStream};
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::protocol::{CloseFrame, Role, WebSocketConfig};
use tokio_tungstenite::tungstenite::{Error as WsError, Message};
use tokio_tungstenite::WebSocketStream;

use shamir_transport_tcp::framing::MAX_FRAME_SIZE_DEFAULT;

use crate::builder::batch::Batch;
use crate::builder::query::Query;
use crate::client::transport::{WsByteStream, WsPeerClose};
use crate::client::LifecycleHooks;
use crate::{AuthKind, Client, ClientError, TokenEndpoint, TokenWsOptions};

const STEP: Duration = Duration::from_secs(5);

/// In-process WebSocket fixture for Raw-mode tests.
async fn pair() -> (WsByteStream<DuplexStream>, WebSocketStream<DuplexStream>) {
    let (client_io, server_io) = duplex(64 * 1024);
    let client = WebSocketStream::from_raw_socket(client_io, Role::Client, None).await;
    let server = WebSocketStream::from_raw_socket(server_io, Role::Server, None).await;
    (WsByteStream::raw(client), server)
}

fn frame(payload: &[u8]) -> Vec<u8> {
    let mut out = (payload.len() as u32).to_be_bytes().to_vec();
    out.extend_from_slice(payload);
    out
}

async fn next_binary(server: &mut WebSocketStream<DuplexStream>) -> Vec<u8> {
    let message = tokio::time::timeout(STEP, server.next())
        .await
        .expect("message in time")
        .expect("stream open")
        .expect("websocket ok");
    match message {
        Message::Binary(bytes) => bytes.to_vec(),
        other => panic!("expected BINARY, got {other:?}"),
    }
}

async fn read_exactly(client: &mut WsByteStream<DuplexStream>, len: usize) -> Vec<u8> {
    let mut out = vec![0u8; len];
    tokio::time::timeout(STEP, client.read_exact(&mut out))
        .await
        .expect("bytes in time")
        .expect("read ok");
    out
}

async fn read_err(client: &mut WsByteStream<DuplexStream>) -> std::io::Error {
    let mut one = [0u8; 1];
    tokio::time::timeout(STEP, client.read(&mut one))
        .await
        .expect("read in time")
        .expect_err("read must fail")
}

#[tokio::test]
async fn outgoing_frame_arrives_without_prefix() {
    let (mut client, mut server) = pair().await;
    client.write_all(&frame(b"hello")).await.unwrap();
    client.flush().await.unwrap();
    assert_eq!(next_binary(&mut server).await, b"hello".to_vec());
}

#[tokio::test]
async fn split_writes_produce_one_message() {
    let (mut client, mut server) = pair().await;
    let whole = frame(b"hello");
    for byte in &whole[..4] {
        client.write_all(&[*byte]).await.unwrap();
    }
    client.flush().await.unwrap();
    assert!(
        tokio::time::timeout(Duration::from_millis(100), server.next())
            .await
            .is_err()
    );
    client.write_all(&whole[4..]).await.unwrap();
    client.flush().await.unwrap();
    assert_eq!(next_binary(&mut server).await, b"hello".to_vec());
}

#[tokio::test]
async fn incoming_message_gets_prefix() {
    let (mut client, mut server) = pair().await;
    server
        .send(Message::Binary(b"world".to_vec().into()))
        .await
        .unwrap();
    assert_eq!(read_exactly(&mut client, 9).await, frame(b"world"));
}

#[tokio::test]
async fn empty_incoming_message_is_invalid_data() {
    let (mut client, mut server) = pair().await;
    server
        .send(Message::Binary(Vec::new().into()))
        .await
        .unwrap();
    let err = read_err(&mut client).await;
    assert_eq!(err.kind(), ErrorKind::InvalidData);
    assert_eq!(
        err.to_string(),
        "raw WebSocket message length outside the frame limit"
    );
}

#[tokio::test]
async fn oversized_incoming_message_is_invalid_data() {
    // tungstenite's own limits are lifted so the Raw length check is the one that fires.
    let lifted = WebSocketConfig::default()
        .max_message_size(None)
        .max_frame_size(None);
    let (client_io, server_io) = duplex(1 << 20);
    let client_ws = WebSocketStream::from_raw_socket(client_io, Role::Client, Some(lifted)).await;
    let mut server = WebSocketStream::from_raw_socket(server_io, Role::Server, None).await;
    let mut client = WsByteStream::raw(client_ws);
    let send = async {
        server
            .send(Message::Binary(
                vec![0u8; MAX_FRAME_SIZE_DEFAULT + 1].into(),
            ))
            .await
            .expect("client consumes the whole message");
    };
    let ((), err) = tokio::join!(send, read_err(&mut client));
    assert_eq!(err.kind(), ErrorKind::InvalidData);
    assert!(
        err.get_ref()
            .is_some_and(|inner| inner.downcast_ref::<WsError>().is_none()),
        "must be the Raw length check, not a tungstenite error: {err}"
    );
    assert_eq!(
        err.to_string(),
        "raw WebSocket message length outside the frame limit"
    );
}

#[tokio::test]
async fn close_with_code_is_reported_once_then_eof() {
    let (mut client, mut server) = pair().await;
    server
        .send(Message::Close(Some(CloseFrame {
            code: CloseCode::from(4011),
            reason: "token_revoked".into(),
        })))
        .await
        .unwrap();
    let err = read_err(&mut client).await;
    assert_eq!(err.kind(), ErrorKind::ConnectionAborted);
    let close = err
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<WsPeerClose>())
        .expect("WsPeerClose inside io::Error");
    assert_eq!(close.code, 4011);
    assert_eq!(&*close.reason, "token_revoked");
    let mut one = [0u8; 1];
    let n = tokio::time::timeout(STEP, client.read(&mut one))
        .await
        .expect("read in time")
        .expect("eof is ok");
    assert_eq!(n, 0);
}

#[tokio::test]
async fn close_without_frame_is_plain_eof() {
    let (mut client, mut server) = pair().await;
    server.send(Message::Close(None)).await.unwrap();
    let mut one = [0u8; 1];
    let n = tokio::time::timeout(STEP, client.read(&mut one))
        .await
        .expect("read in time")
        .expect("eof is ok");
    assert_eq!(n, 0);
}

#[tokio::test]
async fn zero_length_outgoing_frame_is_invalid_data() {
    let (mut client, _server) = pair().await;
    let err = client.write_all(&[0, 0, 0, 0]).await.unwrap_err();
    assert_eq!(err.kind(), ErrorKind::InvalidData);
}

#[test]
fn reason_drops_non_printable_and_non_ascii() {
    let close = WsPeerClose::new(4010, "a\u{e9}b\nc\u{7f}d");
    assert_eq!(&*close.reason, "abcd");
}

#[test]
fn reason_is_cut_to_123_bytes() {
    let long = "x".repeat(300);
    let close = WsPeerClose::new(4010, &long);
    assert_eq!(close.reason.len(), 123);
}

// ---------------------------------------------------------------------------
// wire-dict-3 codec selection on the token WebSocket client
// ([`TokenWsOptions::with_body_codec`](crate::TokenWsOptions)).
//
// Reuses the SAME in-process WebSocket fixture defined above (one duplex
// pair, `WsByteStream::raw` client half, raw `WebSocketStream` server peer)
// — no second fake server, and no network. The client writes the 4-byte
// big-endian frame length prefix and `WsByteStream::raw` strips it, so each
// `Message::Binary` the server peer observes is exactly the request
// envelope; incoming messages get the prefix synthesized back before
// `reader_task` parses them.
// ---------------------------------------------------------------------------

/// Token client over the shared in-process WebSocket fixture, with an
/// explicit session codec (the same post-assemble field `connect_token_ws`
/// sets).
async fn ws_client(codec: BodyCodec) -> (Arc<Client>, WebSocketStream<DuplexStream>) {
    let (client, server) = pair().await;
    let (read, write) = tokio::io::split(client);
    let client = Client::for_test_with_auth_and_codec(
        read,
        write,
        LifecycleHooks::default(),
        AuthKind::Token,
        codec,
    );
    (Arc::new(client), server)
}

/// The exact `DbResponse::Pong` NAMED body: fixmap with one entry,
/// key "kind", value "pong" (the named variant tag of `DbResponse` is
/// `kind`, matching the shared sniffing decoder). 11 bytes total:
/// `81` fixmap{1}, `a4` fixstr(4) "kind", `a4` fixstr(4) "pong".
fn named_pong_body() -> Vec<u8> {
    vec![
        0x81, // fixmap, 1 entry
        0xa4, b'k', b'i', b'n', b'd', // fixstr(4) "kind"
        0xa4, b'p', b'o', b'n', b'g', // fixstr(4) "pong"
    ]
}

/// The exact `DbResponse::Pong` NUMERIC body: bare positive fixint 0
/// (variant index 0 of `DbResponse`).
fn numeric_pong_body() -> Vec<u8> {
    vec![0x00]
}

/// The exact outer NAMED request envelope carrying `DbRequest::Ping`, over a
/// session with `session_id = [0u8; 32]` and request id 1 (the first request
/// of a fresh test client).
///
/// Byte-by-byte recount (59 bytes total):
/// `83` fixmap, 3 entries (`sid`, `rid`, `req`)
/// `a3 73 69 64` fixstr(3) "sid"
/// `c4 20` bin8, 32 bytes
/// 32 × `00` the all-zero test session id
/// `a3 72 69 64` fixstr(3) "rid"
/// `01` positive fixint 1 (the first request id)
/// `a3 72 65 71` fixstr(3) "req"
/// `c4 09` bin8, 9 bytes
/// `81 a2 6f 70 a4 70 69 6e 67` the NAMED Ping body: fixmap{1},
/// key fixstr(2) "op", value fixstr(4) "ping"
fn named_ping_envelope() -> Vec<u8> {
    let mut out = vec![0x83];
    out.extend_from_slice(&[0xa3, b's', b'i', b'd']);
    out.push(0xc4);
    out.push(32);
    out.extend_from_slice(&[0u8; 32]);
    out.extend_from_slice(&[0xa3, b'r', b'i', b'd']);
    out.push(0x01);
    out.extend_from_slice(&[0xa3, b'r', b'e', b'q']);
    out.push(0xc4);
    out.push(9);
    out.extend_from_slice(&[0x81, 0xa2, 0x6f, 0x70, 0xa4, 0x70, 0x69, 0x6e, 0x67]);
    out
}

/// The exact outer NAMED envelope carrying the NUMERIC `DbRequest::Ping`
/// body (`[00]`, variant index 0). Identical envelope structure to
/// [`named_ping_envelope`] except the `req` field is bin8 of 1 byte
/// (51 bytes total vs 59).
fn numeric_ping_envelope() -> Vec<u8> {
    let mut out = vec![0x83];
    out.extend_from_slice(&[0xa3, b's', b'i', b'd']);
    out.push(0xc4);
    out.push(32);
    out.extend_from_slice(&[0u8; 32]);
    out.extend_from_slice(&[0xa3, b'r', b'i', b'd']);
    out.push(0x01);
    out.extend_from_slice(&[0xa3, b'r', b'e', b'q']);
    out.push(0xc4);
    out.push(1);
    out.push(0x00); // the NUMERIC Ping body: bare fixint 0
    out
}

/// Complete a pending request: send the outer named response envelope
/// `{ "rid": rid, "res": <body> }` as one server WebSocket message.
///
/// Byte-by-byte recount: `82` fixmap, 2 entries; `a3 72 69 64` fixstr(3)
/// "rid"; one byte rid (< 128); `a3 72 65 73` fixstr(3) "res"; then the bin
/// framing of the body (`c4` + 1 length byte when < 256, `c5` + 2 length
/// bytes otherwise) and the raw reply body.
async fn reply(server: &mut WebSocketStream<DuplexStream>, rid: u32, body: &[u8]) {
    assert!(rid < 128, "single-byte rid recount");
    let mut frame = vec![0x82];
    frame.extend_from_slice(b"\xa3rid");
    frame.push(rid as u8);
    frame.extend_from_slice(b"\xa3res");
    if body.len() < 256 {
        frame.push(0xc4);
        frame.push(body.len() as u8);
    } else {
        frame.push(0xc5);
        frame.extend_from_slice(&(body.len() as u16).to_be_bytes());
    }
    frame.extend_from_slice(body);
    tokio::time::timeout(STEP, server.send(Message::Binary(frame.into())))
        .await
        .expect("server write in time")
        .expect("websocket ok");
}

#[tokio::test]
async fn named_ping_ws_message_bytes_are_exact() {
    let (client, mut server) = ws_client(BodyCodec::Named).await;
    let pinger = Arc::clone(&client);
    let ping = tokio::spawn(async move { pinger.ping().await });

    let message = next_binary(&mut server).await;
    // Byte-by-byte recount: the client wrote prefix `00 00 00 3B` (59 =
    // envelope length, big-endian u32) before the envelope; `WsByteStream::raw`
    // stripped those 4 bytes, so the observed message is exactly the 59-byte
    // envelope: `83` + "sid" + bin32 + "rid" + `01` + "req" + bin8(9) + body.
    assert_eq!(message.len(), 59);
    assert_eq!(message, named_ping_envelope());

    reply(&mut server, 1, &named_pong_body()).await;
    let pong = tokio::time::timeout(STEP, ping)
        .await
        .expect("ping resolves")
        .expect("task joins");
    assert!(matches!(pong, Ok(())));
}

#[tokio::test]
async fn numeric_ping_ws_message_bytes_are_exact() {
    let (client, mut server) = ws_client(BodyCodec::Numeric).await;
    let pinger = Arc::clone(&client);
    let ping = tokio::spawn(async move { pinger.roundtrip(&DbRequest::Ping).await });

    let message = next_binary(&mut server).await;
    // Byte-by-byte recount: 51-byte envelope (`83` + "sid" + bin32 zeros +
    // "rid" + `01` + "req" + bin8(1) + `00`), preceded on the write side by
    // the stripped 4-byte prefix `00 00 00 33` (51 big-endian). The OUTER
    // envelope stays named under both codecs; only the body codec changes.
    assert_eq!(message.len(), 51);
    assert_eq!(message, numeric_ping_envelope());

    reply(&mut server, 1, &numeric_pong_body()).await;
    let pong = tokio::time::timeout(STEP, ping)
        .await
        .expect("roundtrip resolves")
        .expect("task joins");
    assert!(matches!(pong, Ok(DbResponse::Pong)));
}

/// Regression pin: the fixed bytes below are the declared Named MessagePack
/// shape `[4-byte BE length][named envelope {sid, rid=1, req: bin(body)}]`;
/// the Raw WebSocket stream removes the four-byte transport prefix.
#[tokio::test]
async fn named_batch_frame_bytes_pin() {
    let (client, mut server) = ws_client(BodyCodec::Named).await;
    let mut batch = Batch::new();
    batch.query("u", Query::from("users"));
    let request = DbRequest::Execute {
        query_version: 0,
        db: "db".to_string(),
        batch: batch.build(),
    };
    let executor = Arc::clone(&client);
    let roundtrip = tokio::spawn(async move { executor.roundtrip(&request).await });

    let message = next_binary(&mut server).await;

    // Independent golden body, written from the declared Named field/tag shape (not
    // generated by a serializer):
    // * outer request: 39 bytes = fixmap(4), op="execute", query_version=0,
    //   db="db", and the "batch" key;
    // * batch map: 328 bytes = fixmap(6), id=null, transactional=false,
    //   queries (73 bytes), return_all=true, limits (202 bytes), and
    //   result_encoding="name" (21 bytes);
    // * query entry inside queries: 62 bytes = fixmap(3), from="users",
    //   select (35 bytes including its key), and return_result=true;
    // * limits: 202 bytes = key "limits" (7) plus a ten-entry map (195);
    //   the map is 1 header byte plus key/value groups of
    //   13 + 22 + 25 + 21 + 19 + 18 + 21 + 20 + 19 + 16 = 194 bytes, in
    //   declared BatchLimits order, totaling 195. Thus 39 + 328 = 367 body
    //   bytes (0x016f).
    const EXPECTED_BODY: &[u8] = &[
        // 39-byte DbRequest: {op:"execute", query_version:0, db:"db", batch:...}
        0x84, 0xa2, b'o', b'p', 0xa7, b'e', b'x', b'e', b'c', b'u', b't', b'e', 0xad, b'q', b'u',
        b'e', b'r', b'y', b'_', b'v', b'e', b'r', b's', b'i', b'o', b'n', 0x00, 0xa2, b'd', b'b',
        0xa2, b'd', b'b', 0xa5, b'b', b'a', b't', b'c', b'h',
        // Batch map header, id=null, transactional=false (20 bytes).
        0x86, 0xa2, b'i', b'd', 0xc0, 0xad, b't', b'r', b'a', b'n', b's', b'a', b'c', b't', b'i',
        b'o', b'n', b'a', b'l', 0xc2,
        // queries key + one-entry map + alias "u" (11 bytes before entry).
        0xa7, b'q', b'u', b'e', b'r', b'i', b'e', b's', 0x81, 0xa1, b'u',
        // 62-byte flattened query entry: from="users" (11), select (35), return_result=true (15).
        0x83, 0xa4, b'f', b'r', b'o', b'm', 0xa5, b'u', b's', b'e', b'r', b's', 0xa6, b's', b'e',
        b'l', b'e', b'c', b't',
        // 28-byte Select map: items=[{type:"all"}], distinct=false.
        0x82, 0xa5, b'i', b't', b'e', b'm', b's', 0x91, 0x81, 0xa4, b't', b'y', b'p', b'e', 0xa3,
        b'a', b'l', b'l', 0xa8, b'd', b'i', b's', b't', b'i', b'n', b'c', b't', 0xc2, 0xad, b'r',
        b'e', b't', b'u', b'r', b'n', b'_', b'r', b'e', b's', b'u', b'l', b't', 0xc3,
        // return_all=true (12 bytes).
        0xaa, b'r', b'e', b't', b'u', b'r', b'n', b'_', b'a', b'l', b'l', 0xc3,
        // limits key + 10-entry map (202 bytes total; values follow defaults).
        0xa6, b'l', b'i', b'm', b'i', b't', b's', 0x8a, 0xab, b'm', b'a', b'x', b'_', b'q', b'u',
        b'e', b'r', b'i', b'e', b's', 0x32, 0xb4, b'm', b'a', b'x', b'_', b'd', b'e', b'p', b'e',
        b'n', b'd', b'e', b'n', b'c', b'y', b'_', b'd', b'e', b'p', b't', b'h', 0x0a, 0xb7, b'm',
        b'a', b'x', b'_', b'e', b'x', b'e', b'c', b'u', b't', b'i', b'o', b'n', b'_', b't', b'i',
        b'm', b'e', b'_', b's', b'e', b'c', b's', 0x1e, 0xaf, b'm', b'a', b'x', b'_', b'r', b'e',
        b's', b'u', b'l', b't', b'_', b's', b'i', b'z', b'e', 0xce, 0x00, 0xa0, 0x00, 0x00, 0xb1,
        b'm', b'a', b'x', b'_', b'n', b'e', b's', b't', b'i', b'n', b'g', b'_', b'd', b'e', b'p',
        b't', b'h', 0x04, 0xae, b'm', b'a', b'x', b'_', b'i', b't', b'e', b'r', b'a', b't', b'i',
        b'o', b'n', b's', 0xcd, 0x03, 0xe8, 0xb1, b'm', b'a', b'x', b'_', b't', b'o', b't', b'a',
        b'l', b'_', b'q', b'u', b'e', b'r', b'i', b'e', b's', 0xcd, 0x27, 0x10, 0xae, b'm', b'a',
        b'x', b'_', b't', b'o', b't', b'a', b'l', b'_', b'w', b'o', b'r', b'k', 0xce, 0x00, 0x0f,
        0x42, 0x40, 0xad, b'm', b'a', b'x', b'_', b'p', b'a', b'g', b'e', b'_', b's', b'i', b'z',
        b'e', 0xce, 0x00, 0x01, 0x86, 0xa0, 0xaa, b'm', b'a', b'x', b'_', b'o', b'f', b'f', b's',
        b'e', b't', 0xce, 0x00, 0x0f, 0x42, 0x40,
        // result_encoding="name" (21 bytes); end of the 367-byte body.
        0xaf, b'r', b'e', b's', b'u', b'l', b't', b'_', b'e', b'n', b'c', b'o', b'd', b'i', b'n',
        b'g', 0xa4, b'n', b'a', b'm', b'e',
    ];
    assert_eq!(EXPECTED_BODY.len(), 367);

    // Envelope recount: 48-byte named header (map 1, sid key 4, bin8 header 2,
    // 32 zero SID bytes, rid key 4 + value 1, req key 4), then bin16 header
    // (3: c5 01 6f) + 367 body bytes = 418 total. The 4-byte write prefix is
    // 00 00 01 a2 (418, big-endian), making the full prefixed frame 422 bytes.
    let expected = [
        &[0x83u8][..],
        &b"\xa3sid"[..],
        &[0xc4, 0x20],
        &[0u8; 32],
        &b"\xa3rid"[..],
        &[0x01],
        &b"\xa3req"[..],
        &[0xc5, 0x01, 0x6f],
        EXPECTED_BODY,
    ]
    .concat();
    assert_eq!(expected.len(), 418);
    assert_eq!(message, expected);

    let batch_response = shamir_query_types::batch::BatchResponse {
        id: shamir_types::types::value::QueryValue::Null,
        results: TMap::default(),
        execution_plan: Vec::new(),
        edge_provenance: TMap::default(),
        execution_time_us: 3,
        transaction: None,
        interner_delta: TMap::default(),
    };
    let body = rmp_serde::to_vec_named(&DbResponse::Batch {
        response: batch_response,
    })
    .expect("named batch response encodes");
    reply(&mut server, 1, &body).await;
    let response = tokio::time::timeout(STEP, roundtrip)
        .await
        .expect("roundtrip resolves")
        .expect("task joins")
        .expect("batch decodes");
    assert!(matches!(response, DbResponse::Batch { .. }));
}

/// A Named reply decodes to `Pong` under BOTH session codecs, and a Numeric
/// reply does too: the reply decoder is the shared sniffing one
/// (`decode_db_response`), independent of the request codec selection.
#[tokio::test]
async fn reply_bodies_decode_under_both_session_codecs() {
    for codec in [BodyCodec::Named, BodyCodec::Numeric] {
        let (client, mut server) = ws_client(codec).await;
        let pinger = Arc::clone(&client);
        let ping = tokio::spawn(async move { pinger.roundtrip(&DbRequest::Ping).await });
        let _request = next_binary(&mut server).await;
        reply(&mut server, 1, &named_pong_body()).await;
        let pong = tokio::time::timeout(STEP, ping)
            .await
            .expect("named reply resolves")
            .expect("task joins")
            .expect("decodes");
        assert!(matches!(pong, DbResponse::Pong), "codec {codec:?}");

        let (client, mut server) = ws_client(codec).await;
        let pinger = Arc::clone(&client);
        let ping = tokio::spawn(async move { pinger.roundtrip(&DbRequest::Ping).await });
        let _request = next_binary(&mut server).await;
        reply(&mut server, 1, &numeric_pong_body()).await;
        let pong = tokio::time::timeout(STEP, ping)
            .await
            .expect("numeric reply resolves")
            .expect("task joins")
            .expect("decodes");
        assert!(matches!(pong, DbResponse::Pong), "codec {codec:?}");
    }
}

/// Admin operations are refused LOCALLY (`token_request_denied`) before any
/// request is encoded or written — for both session codecs.
#[tokio::test]
async fn admin_requests_refused_before_encoding_under_both_codecs() {
    for codec in [BodyCodec::Named, BodyCodec::Numeric] {
        let (client_to_server, mut from_client) = duplex(64 * 1024);
        let (mut to_client, client_reader) = duplex(64 * 1024);
        let client = Client::for_test_with_auth_and_codec(
            client_reader,
            client_to_server,
            LifecycleHooks::default(),
            AuthKind::Token,
            codec,
        );
        let err = tokio::time::timeout(
            STEP,
            client.create_api_token(shamir_query_builder::token_admin::create_api_token("label")),
        )
        .await
        .expect("admin refusal in time")
        .expect_err("admin refused");
        match err {
            ClientError::Db { code, .. } => assert_eq!(code, "token_request_denied"),
            other => panic!("codec {codec:?}: expected refusal, got {other:?}"),
        }

        // `create_api_token` calls `require_scram` before `roundtrip`; the
        // rejected operation therefore writes nothing and allocates no rid.
        // Check the still-open writer before sending the follow-up ping.
        let mut probe = [0u8; 1];
        match tokio::time::timeout(Duration::from_millis(100), from_client.read(&mut probe)).await {
            Err(_) => {}
            Ok(Ok(0)) => panic!("codec {codec:?}: writer closed before follow-up"),
            Ok(Ok(n)) => panic!("codec {codec:?}: refusal wrote {n} bytes before follow-up"),
            Ok(Err(error)) => panic!("codec {codec:?}: read before follow-up failed: {error}"),
        }

        let client = Arc::new(client);
        let pinger = Arc::clone(&client);
        let ping = tokio::spawn(async move { pinger.ping().await });

        let mut prefix = [0u8; 4];
        tokio::time::timeout(STEP, from_client.read_exact(&mut prefix))
            .await
            .expect("ping frame prefix in time")
            .expect("ping frame prefix read");
        let envelope_len = u32::from_be_bytes(prefix) as usize;
        let mut envelope = vec![0u8; envelope_len];
        tokio::time::timeout(STEP, from_client.read_exact(&mut envelope))
            .await
            .expect("ping envelope in time")
            .expect("ping envelope read");
        assert!(envelope.len() > 43, "codec {codec:?}: short envelope");
        assert_eq!(&envelope[39..43], b"\xa3rid", "codec {codec:?}");
        // In the outer MessagePack envelope, rid is the byte at offset 43.
        assert_eq!(envelope[43], 1, "codec {codec:?}: first ping rid");

        let body = match codec {
            BodyCodec::Named => named_pong_body(),
            BodyCodec::Numeric => numeric_pong_body(),
        };
        let mut response = vec![0x82];
        response.extend_from_slice(b"\xa3rid");
        response.push(1);
        response.extend_from_slice(b"\xa3res");
        response.push(0xc4);
        response.push(body.len() as u8);
        response.extend_from_slice(&body);
        tokio::time::timeout(STEP, to_client.write_all(&frame(&response)))
            .await
            .expect("ping response write in time")
            .expect("ping response write");
        tokio::time::timeout(STEP, ping)
            .await
            .expect("ping resolves in time")
            .expect("ping task joins")
            .expect("ping response decodes");
    }
}

fn any_token() -> crate::ApiToken {
    let (id, secret) = generate_token_parts().expect("token parts");
    crate::ApiToken::new(encode_token(&id, &secret).to_string()).expect("token")
}

/// Codec selection touches ONLY `body_codec`: the connect / handshake /
/// request timeout fields keep their values, and a fresh options struct
/// keeps its defaults — so the dial path semantics are untouched.
#[test]
fn with_body_codec_leaves_timeouts_and_defaults_untouched() {
    let endpoint = TokenEndpoint::plain_loopback("127.0.0.1:1".parse().unwrap()).expect("endpoint");

    let fresh = TokenWsOptions::new(endpoint.clone(), any_token());
    // Defaults recount: connect 10s, handshake 30s, request 60s, Numeric.
    assert_eq!(fresh.connect_timeout, Some(Duration::from_secs(10)));
    assert_eq!(fresh.handshake_timeout, Some(Duration::from_secs(30)));
    assert_eq!(fresh.request_timeout, Some(Duration::from_secs(60)));
    assert_eq!(fresh.body_codec, BodyCodec::Numeric);

    let selected = TokenWsOptions::new(endpoint, any_token())
        .with_connect_timeout(Some(Duration::from_secs(1)))
        .with_handshake_timeout(Some(Duration::from_secs(2)))
        .with_request_timeout(Some(Duration::from_secs(3)))
        .with_body_codec(BodyCodec::Numeric);
    assert_eq!(selected.body_codec, BodyCodec::Numeric);
    // The codec builder itself did not disturb the timeout knobs set
    // before it: each custom value set above survives unchanged.
    assert_eq!(selected.connect_timeout, Some(Duration::from_secs(1)));
    assert_eq!(selected.handshake_timeout, Some(Duration::from_secs(2)));
    assert_eq!(selected.request_timeout, Some(Duration::from_secs(3)));
}

/// Behavioural proof the request codec does not alter token WebSocket
/// connection setup: both codecs time out during the same stalled loopback
/// handshake while the listener remains bound and does not accept.
#[tokio::test]
async fn codec_choice_does_not_change_connect_outcome() {
    let listener = tokio::time::timeout(
        Duration::from_secs(5),
        tokio::net::TcpListener::bind("127.0.0.1:0"),
    )
    .await
    .expect("bind completes within the test budget")
    .expect("bind ephemeral loopback port");
    let address = listener.local_addr().expect("listener address");
    let endpoint = TokenEndpoint::plain_loopback(address).expect("endpoint");

    let handshake_timeout = Duration::from_millis(100);
    let mut outcomes = Vec::new();
    for codec in [BodyCodec::Named, BodyCodec::Numeric] {
        let opts = TokenWsOptions::new(endpoint.clone(), any_token())
            .with_body_codec(codec)
            .with_connect_timeout(Some(Duration::from_secs(2)))
            .with_handshake_timeout(Some(handshake_timeout));
        let result = tokio::time::timeout(Duration::from_secs(5), Client::connect_token_ws(opts))
            .await
            .expect("connect attempt resolves within the test budget");
        let (duration, phase) = match result {
            Err(ClientError::HandshakeTimeout(duration, phase)) => (duration, phase),
            Err(other) => panic!("expected HandshakeTimeout, got {other:?}"),
            Ok(_) => panic!("listener without an accept unexpectedly completed the handshake"),
        };
        assert_eq!(duration, handshake_timeout);
        assert_eq!(&*phase, "tcp");
        outcomes.push((duration, phase));
    }
    assert_eq!(
        outcomes[0], outcomes[1],
        "both codecs must observe the identical typed handshake timeout"
    );
    assert_eq!(
        listener.local_addr().expect("listener remains bound"),
        address
    );
}
