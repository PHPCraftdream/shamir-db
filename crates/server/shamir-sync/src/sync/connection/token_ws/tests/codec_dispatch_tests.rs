//! WIRE-DICT-2.5b — codec dispatch at the real `run_token_halves` loop.
//!
//! The loop is driven without any network: the transport is replaced by
//! channel-backed [`FrameReader`]/[`FrameWriter`] doubles and the database by
//! a test-only [`NativeDbHandler`] double that records the codec it received
//! and answers with a `DbResponse::Pong` encoded in that codec. Each test
//! asserts the handler-visible codec and the exact inner reply bytes, or the
//! exact outer codec-neutral `invalid_request` envelope plus the untouched
//! session activity timestamp.

use std::future::Future;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use shamir_connect::common::envelope::RequestEnvelope;
use shamir_connect::common::time::UnixNanos;
use shamir_connect::server::audit_chain::{
    AuditAppender, AuditChain, AuditChainWriter, AuditEntry,
};
use shamir_connect::server::conn_services::ConnectionServices;
use shamir_connect::server::session::Session;
use shamir_connect::server::token::{OwnerFloors, TokenChannels, TokenId, TokenMode};
use shamir_connect::server::token_session::TokenSocketCaps;
use shamir_connect::server::TokenSessionStore;
use shamir_query_types::wire::codec::wire_encode;
use shamir_query_types::wire::preflight::{encode_reply, BodyCodec};
use shamir_query_types::wire::{DbRequest, DbResponse};
use shamir_transport_http::{
    AuthHeader, Endpoint as HttpEndpoint, GateDecision, PeerInfo, TokenGate,
};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

use crate::framer::{FrameReader, FrameWriter, FramerError};
use crate::http_rest::{NativeDbHandler, RestGate, RestGateRails};
use crate::http_ws::TokenWsCancelRegistry;
use crate::security::config::TokensConfig;
use crate::security::tokens::{NewToken, TokenService, TokenServiceOptions};
use crate::sync::connection::token_ws::{run_token_halves, TokenLoopContext};

// ---------------------------------------------------------------------------
// Test doubles
// ---------------------------------------------------------------------------

struct Owners;
impl OwnerFloors for Owners {
    fn floor_if_present(&self, _: &[u8; 16]) -> Option<u64> {
        Some(0)
    }
}

struct Audit;
impl AuditAppender for Audit {
    fn append_entry(&self, _: &AuditEntry) -> Result<(), std::io::Error> {
        Ok(())
    }
    fn checkpoint(&self, _: u64, _: &[u8; 32]) -> Result<(), std::io::Error> {
        Ok(())
    }
}

struct Reader {
    rx: mpsc::Receiver<Vec<u8>>,
}
impl FrameReader for Reader {
    async fn read_frame_into(&mut self, _: usize, target: &mut Vec<u8>) -> Result<(), FramerError> {
        let bytes = self
            .rx
            .recv()
            .await
            .ok_or_else(|| FramerError::Io("reader channel closed".into()))?;
        target.clear();
        target.extend_from_slice(&bytes);
        Ok(())
    }
}

struct Writer {
    tx: mpsc::Sender<Vec<u8>>,
}
impl FrameWriter for Writer {
    async fn write_frame_into(&mut self, _: &[u8], _: &mut Vec<u8>) -> Result<(), FramerError> {
        Err(FramerError::Io("unexpected framed write".into()))
    }
    async fn write_frame_prereserved(&mut self, bytes: Vec<u8>) -> Result<(), FramerError> {
        let len = u32::from_be_bytes(bytes[..4].try_into().expect("length prefix")) as usize;
        self.tx
            .send(bytes[4..4 + len].to_vec())
            .await
            .map_err(|_| FramerError::Io("writer channel closed".into()))
    }
    async fn shutdown(&mut self) {}
    async fn close_with(&mut self, _: u16, _: &str) {}
}

/// Test-only `NativeDbHandler` double: records the codec it was handed and
/// answers `DbResponse::Pong` encoded in that codec (the same mirroring rule
/// the production handler follows).
struct CodecCapture {
    codec: std::sync::Mutex<Option<BodyCodec>>,
}

impl CodecCapture {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            codec: std::sync::Mutex::new(None),
        })
    }

    fn codec_seen(&self) -> Option<BodyCodec> {
        *self.codec.lock().expect("codec lock")
    }
}

impl NativeDbHandler for CodecCapture {
    fn handle_decoded<'a>(
        &'a self,
        _: &'a Session,
        _: DbRequest,
        _: &'a ConnectionServices,
        codec: BodyCodec,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<u8>, String>> + Send + 'a>> {
        *self.codec.lock().expect("codec lock") = Some(codec);
        let pong = encode_reply(&DbResponse::Pong, codec).map_err(|e| e.to_string());
        Box::pin(async move { pong })
    }

    fn cleanup_session(&self, _: &[u8; 32]) {}
}

/// Decode exactly one numeric positional response `[1, rid, res-bin]`.
fn decode_success(bytes: &[u8]) -> (Option<u32>, Vec<u8>) {
    assert_eq!(
        shamir_connect::common::msgpack_extent::scan(bytes),
        Some(bytes.len()),
        "success reply must contain exactly one MessagePack value"
    );
    let value: rmpv::Value = rmp_serde::from_slice(bytes).expect("outer success envelope decodes");
    let fields = value
        .as_array()
        .expect("outer success envelope is positional");
    assert_eq!(fields.len(), 3, "outer success envelope arity");
    assert_eq!(fields[0].as_u64(), Some(1), "outer success role");
    let rid = match &fields[1] {
        rmpv::Value::Nil => None,
        rmpv::Value::Integer(id) => Some(
            u32::try_from(id.as_u64().expect("response rid is unsigned")).expect("rid fits u32"),
        ),
        other => panic!("response rid has invalid type: {other:?}"),
    };
    let res = match &fields[2] {
        rmpv::Value::Binary(bytes) => bytes.clone(),
        other => panic!("response payload is not bin: {other:?}"),
    };
    (rid, res)
}

/// Decode exactly one numeric positional error `[2, rid-or-nil, string]`.
fn decode_error(bytes: &[u8]) -> (Option<u32>, String) {
    assert_eq!(
        shamir_connect::common::msgpack_extent::scan(bytes),
        Some(bytes.len()),
        "error reply must contain exactly one MessagePack value"
    );
    let value: rmpv::Value = rmp_serde::from_slice(bytes).expect("outer error envelope decodes");
    let fields = value
        .as_array()
        .expect("outer error envelope is positional");
    assert_eq!(fields.len(), 3, "outer error envelope arity");
    assert_eq!(fields[0].as_u64(), Some(2), "outer error role");
    let rid = match &fields[1] {
        rmpv::Value::Nil => None,
        rmpv::Value::Integer(id) => {
            Some(u32::try_from(id.as_u64().expect("error rid is unsigned")).expect("rid fits u32"))
        }
        other => panic!("error rid has invalid type: {other:?}"),
    };
    let error = fields[2]
        .as_str()
        .expect("error payload is string")
        .to_owned();
    (rid, error)
}

// ---------------------------------------------------------------------------
// Harness
// ---------------------------------------------------------------------------

fn wire_frame(sid: &[u8; 32], rid: u32, body: &[u8]) -> Vec<u8> {
    RequestEnvelope::new(*sid, Some(rid), body.to_vec())
        .to_msgpack()
        .expect("encode envelope")
}

fn peer() -> PeerInfo {
    PeerInfo {
        addr: SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 7340),
        tls: true,
        forwarded_for: Vec::new(),
    }
}

struct Harness {
    request_tx: mpsc::Sender<Vec<u8>>,
    response_rx: mpsc::Receiver<Vec<u8>>,
    session: Arc<Session>,
    handler: Arc<CodecCapture>,
    // Keeps the token store directory alive for the whole test.
    _temp: tempfile::TempDir,
}

async fn harness() -> Harness {
    let now = UnixNanos::try_now().expect("system clock").as_u64();
    // Seed the session one second in the past so a real `touch_at` strictly
    // moves `last_activity_ns` (it is a fetch_max).
    let created = now.saturating_sub(1_000_000_000);
    let temp = tempfile::TempDir::new().expect("tempdir");
    let service = Arc::new(
        TokenService::open(TokenServiceOptions {
            data_dir: temp.path().to_path_buf(),
            token_key: Zeroizing::new([3; 32]),
            owners: Arc::new(Owners),
            sessions: Arc::new(TokenSessionStore::new()),
            audit: Arc::new(AuditChainWriter::new(
                AuditChain::new([2; 32]),
                Arc::new(Audit),
            )),
            config: TokensConfig::default(),
            read_only_node: false,
            clock: Arc::new(move || Some(now)),
        })
        .await
        .expect("token service"),
    );
    let created_token = service
        .create(NewToken {
            owner_user_id: [7; 16],
            owner_roles: vec!["reader".into()],
            label: "codec-dispatch-test".into(),
            ttl_secs: Some(60),
            mode: TokenMode::ReadOnly,
            channels: TokenChannels::Ws,
            databases: None,
        })
        .await
        .expect("create token");
    let gate = RestGate::new(
        Arc::clone(&service),
        Arc::new(move || Some(now)),
        RestGateRails {
            plaintext_remote: false,
            allow_plaintext_write: false,
        },
    );
    let grant = match gate
        .authenticate(
            AuthHeader::Single(format!("Bearer {}", created_token.token.as_str()).as_bytes()),
            HttpEndpoint::Ws,
            peer(),
        )
        .await
    {
        GateDecision::Allow(grant) => Arc::new(grant),
        _ => panic!("WS auth failed"),
    };
    let sid = [8; 32];
    let session = Session::for_token(&grant, "alice".into(), created, sid);
    let session = service
        .sessions()
        .admit(
            sid,
            session,
            TokenSocketCaps {
                per_token: 1,
                per_owner: 1,
            },
        )
        .expect("admit session");
    let registry = Arc::new(TokenWsCancelRegistry::default());
    let registration = registry.register(TokenId(grant.state.record().id));
    let handler = CodecCapture::new();
    let shutdown = CancellationToken::new();
    let (request_tx, request_rx) = mpsc::channel(4);
    let (response_tx, response_rx) = mpsc::channel(4);
    let context = TokenLoopContext {
        service: Arc::clone(&service),
        handler: Arc::clone(&handler) as Arc<dyn NativeDbHandler>,
        grant: Arc::clone(&grant),
        session: Arc::clone(&session),
        expires_at_ns: grant.state.record().expires_at_ns,
        cancel: registration.token(),
        shutdown,
        max_in_flight: 1,
        ping_interval: Duration::from_secs(3600),
        pong_timeout: Duration::from_secs(3600),
        registration,
    };
    // The reader's channel is closed when `request_tx` is dropped, ending the
    // loop; dropping the sender at the end of each test tears the loop down.
    tokio::spawn(run_token_halves(
        context,
        Reader { rx: request_rx },
        Writer { tx: response_tx },
        CancellationToken::new(),
        CancellationToken::new(),
    ));
    Harness {
        request_tx,
        response_rx,
        session,
        handler,
        _temp: temp,
    }
}

async fn recv_reply(response_rx: &mut mpsc::Receiver<Vec<u8>>) -> Vec<u8> {
    tokio::time::timeout(Duration::from_secs(5), response_rx.recv())
        .await
        .expect("reply bounded")
        .expect("reply frame")
}

// ---------------------------------------------------------------------------
// Hand-derived literals used below (each recounted by hand):
// - `00`            = 1 byte (positive fixint 0 = the bare numeric Ping id).
// - `81 63 c0`      = 3 bytes (fixmap1, key 99 = 0x63, nil) = {99: nil}.
// - `80`            = 1 byte (fixmap0 = the empty map).
// Every other request/reply byte vector is produced by an encoder
// (`rmp_serde::to_vec_named`, `encode_reply`) or built from named
// fragment constants (`0x81`, `0xa5`, ...) whose spelling is recounted
// inline at the construction site.
// ---------------------------------------------------------------------------

fn numeric_alias_cap_overflow_body() -> Vec<u8> {
    let mut body = vec![
        0x81, 0x02, // Execute
        0x82, 0x01, 0xa1, 0x78, // db: "x"
        0x02, 0x82, 0x00, 0xc0, 0x07, // batch: {id: nil, queries: ...}
        0xde, 0x03, 0xe9, // map16 with 1001 aliases
    ];
    // Each tiny numeric alias entry has an empty alias and a minimal
    // numeric QueryEntry value. 1001 entries trigger the queries alias cap
    // before typed decoding, matching the numeric preflight producer case.
    for _ in 0..1001 {
        body.extend_from_slice(&[0xa0, 0x81, 0x00, 0x81, 0x59, 0x00]);
    }
    body
}

async fn expect_invalid_request(
    harness: &mut Harness,
    rid: u32,
    body: &[u8],
    seeded_activity: u64,
) {
    tokio::time::timeout(
        Duration::from_secs(5),
        harness.request_tx.send(wire_frame(&[8; 32], rid, body)),
    )
    .await
    .expect("send bounded")
    .expect("send frame");
    let bytes = recv_reply(&mut harness.response_rx).await;
    let (error_rid, error) = decode_error(&bytes);
    assert_eq!(error_rid, Some(rid));
    assert_eq!(error, "invalid_request");
    // A refused body never touches the session: the activity timestamp is
    // exactly the seeded value.
    assert_eq!(
        harness
            .session
            .last_activity_ns
            .load(std::sync::atomic::Ordering::Relaxed),
        seeded_activity,
        "refused body must not touch the session"
    );
    assert!(
        harness.handler.codec_seen().is_none(),
        "refused body must never reach the handler"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn numeric_ping_is_answered_by_numeric_pong() {
    let mut harness = harness().await;
    let seeded = harness
        .session
        .last_activity_ns
        .load(std::sync::atomic::Ordering::Relaxed);

    let numeric_ping = wire_encode(&DbRequest::Ping).expect("encode numeric Ping");
    tokio::time::timeout(
        Duration::from_secs(5),
        harness
            .request_tx
            .send(wire_frame(&[8; 32], 1, &numeric_ping)),
    )
    .await
    .expect("send bounded")
    .expect("send frame");

    let bytes = recv_reply(&mut harness.response_rx).await;
    let (success_rid, response) = decode_success(&bytes);
    assert_eq!(success_rid, Some(1));
    assert_eq!(harness.handler.codec_seen(), Some(BodyCodec::Numeric));
    assert_eq!(
        response,
        wire_encode(&DbResponse::Pong).expect("encode numeric Pong")
    );
    // A successful decode touched the session (strictly past the seed).
    let touched = harness
        .session
        .last_activity_ns
        .load(std::sync::atomic::Ordering::Relaxed);
    assert!(touched > seeded, "successful decode must touch the session");
}

#[tokio::test(flavor = "current_thread")]
async fn numeric_ping_body_00_is_answered_by_numeric_pong() {
    let mut harness = harness().await;

    // Hand-derived literal `00`: 1 byte, positive fixint 0, the bare
    // declaration-order id of `DbRequest::Ping`. Recounted byte-by-byte:
    // the vector is `[0x00]`, `len() == 1`.
    let numeric_ping = [0x00u8];
    assert_eq!(numeric_ping.len(), 1, "recount: numeric Ping is one byte");
    tokio::time::timeout(
        Duration::from_secs(5),
        harness
            .request_tx
            .send(wire_frame(&[8; 32], 2, &numeric_ping)),
    )
    .await
    .expect("send bounded")
    .expect("send frame");

    let bytes = recv_reply(&mut harness.response_rx).await;
    let (response_rid, response) = decode_success(&bytes);
    assert_eq!(response_rid, Some(2));
    assert_eq!(harness.handler.codec_seen(), Some(BodyCodec::Numeric));
    assert_eq!(
        response,
        wire_encode(&DbResponse::Pong).expect("encode numeric Pong")
    );
}

#[tokio::test(flavor = "current_thread")]
async fn numeric_unknown_id_81_63_c0_and_empty_map_80_are_invalid_request_without_touch() {
    // Hand-derived literal `81 63 c0`: 3 bytes = fixmap1 (0x81), unsigned
    // key 99 (0x63; 6*16+3 = 99), nil (0xc0) — the body {99: nil}. Recounted
    // byte-by-byte below.
    let unknown_id: [u8; 3] = [0x81, 0x63, 0xc0];
    assert_eq!(unknown_id.len(), 3, "recount: {{99:nil}} is three bytes");
    let mut first = harness().await;
    let seeded = first
        .session
        .last_activity_ns
        .load(std::sync::atomic::Ordering::Relaxed);
    expect_invalid_request(&mut first, 3, &unknown_id, seeded).await;
    drop(first);

    // Hand-derived literal `80`: 1 byte = fixmap0, the empty map the sniff
    // cannot classify. Recounted byte-by-byte below.
    let empty_map: [u8; 1] = [0x80];
    assert_eq!(empty_map.len(), 1, "recount: empty map is one byte");
    let mut second = harness().await;
    let seeded = second
        .session
        .last_activity_ns
        .load(std::sync::atomic::Ordering::Relaxed);
    expect_invalid_request(&mut second, 4, &empty_map, seeded).await;
}

#[tokio::test(flavor = "current_thread")]
async fn numeric_alias_cap_overflow_still_answers_invalid_request() {
    let mut harness = harness().await;
    let seeded = harness
        .session
        .last_activity_ns
        .load(std::sync::atomic::Ordering::Relaxed);
    let body = numeric_alias_cap_overflow_body();
    expect_invalid_request(&mut harness, 5, &body, seeded).await;
}
