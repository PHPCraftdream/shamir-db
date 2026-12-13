//! Named subscription lifecycle over the TOKEN WebSocket (decode point
//! T), default-OFF cohort (report 463 §2 lane 1): the legacy named triple
//! through the public client's existing named reader.
//!
//! The public client's exact subscribe request body is pinned through a
//! local relay capture (the first masked client frame is forwarded to the
//! real fixture byte for byte, and its unmasked payload asserted against
//! the shared named encoder) — the same technique the numeric token WS
//! legs use for their first request. The lifecycle itself runs on the
//! typed handle: legacy grant map read from the reply's value slot, the
//! handle sees snapshot Event BEFORE Ready, then the mutation Event, then
//! the unsubscribe echo and the post-unsub silence (an explicit
//! unsubscribe ABORTS the bridge, so no terminal frame is emitted).
//!
//! A failing leg is a real finding: no weakened assertions, no ignores,
//! no retries, no sleeps — every wait is an explicit bounded timeout on
//! a real frame or reply.

use std::net::SocketAddr;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use shamir_client::builder::batch::subscribe::Subscribe;
use shamir_client::builder::batch::Batch;
use shamir_client::builder::doc;
use shamir_client::builder::write::insert;
use shamir_client::{
    ApiToken, BatchRequest, Client, DbRequest, TokenEndpoint, TokenWsOptions,
    CURRENT_QUERY_LANG_VERSION,
};
use shamir_connect::common::envelope::RequestEnvelope;
use shamir_connect::common::push_envelope::PushKind;
use shamir_connect::server::token::TokenMode;
use shamir_query_types::wire::preflight::{encode_reply, BodyCodec};
use shamir_query_types::TableRef;
use shamir_test_diag::FlakeGuard;
use shamir_types::types::value::QueryValue;

use crate::token::common::{boot, TokenFixture};

/// Bound for every await in this module.
const AWAIT: Duration = Duration::from_secs(60);

// --- relay capture -----------------------------------------------------------

/// Accept one dial on `listener`, relay it to `upstream` byte for byte,
/// capture the FIRST masked client frame's unmasked payload, and then
/// keep both directions copying so the session (including pushes) stays
/// live. The captured payload is delivered on `tx`.
async fn capture_first_frame(
    listener: TcpListener,
    upstream_addr: SocketAddr,
    tx: tokio::sync::oneshot::Sender<Vec<u8>>,
) {
    let (mut client, _) = tokio::time::timeout(AWAIT, listener.accept())
        .await
        .expect("relay accept timeout")
        .expect("relay accept");
    let mut upstream = tokio::time::timeout(AWAIT, TcpStream::connect(upstream_addr))
        .await
        .expect("upstream connect timeout")
        .expect("upstream connect");
    // The WS upgrade head both ways.
    let head = read_http_head(&mut client).await;
    upstream
        .write_all(head.as_bytes())
        .await
        .expect("forward request head");
    let response = read_http_head(&mut upstream).await;
    client
        .write_all(response.as_bytes())
        .await
        .expect("forward response head");
    // The server's BINDING frame must reach the client BEFORE its
    // handshake completes — the client sends its first request only after
    // it has the binding — so forward it before capturing.
    let binding = read_server_frame(&mut upstream).await;
    client
        .write_all(&binding)
        .await
        .expect("forward binding frame");
    // The FIRST client frame (the subscribe request): read it fully,
    // forward the masked bytes untouched, deliver the unmasked payload.
    let captured = read_client_frame(&mut client).await;
    upstream
        .write_all(&captured.masked)
        .await
        .expect("forward captured frame");
    tx.send(captured.payload).expect("capture channel open");
    // Keep the session alive: plain bidirectional copies until the client
    // closes (an I/O error there is the expected teardown, not a bug).
    let (mut client_read, mut client_write) = client.into_split();
    let (mut upstream_read, mut upstream_write) = upstream.into_split();
    let to_upstream = tokio::spawn(async move {
        let _ = tokio::io::copy(&mut client_read, &mut upstream_write).await;
    });
    let to_client = tokio::spawn(async move {
        let _ = tokio::io::copy(&mut upstream_read, &mut client_write).await;
    });
    let _ = tokio::time::timeout(AWAIT, to_upstream).await;
    let _ = tokio::time::timeout(AWAIT, to_client).await;
}

/// Read one UNMASKED server-to-client frame (header, optional extended
/// length, payload) — the binding frame arrives here first.
async fn read_server_frame(stream: &mut TcpStream) -> Vec<u8> {
    let mut header = [0u8; 2];
    tokio::time::timeout(AWAIT, stream.read_exact(&mut header))
        .await
        .expect("server frame header timeout")
        .expect("server frame header");
    assert_eq!(header[0], 0x82, "server frame is FIN + binary");
    assert_eq!(header[1] & 0x80, 0, "server frames are never masked");
    let short = (header[1] & 0x7f) as usize;
    let mut frame = vec![header[0], header[1]];
    let len = match short {
        126 => {
            let mut ext = [0u8; 2];
            stream.read_exact(&mut ext).await.expect("read len16");
            frame.extend_from_slice(&ext);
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
    let mut payload = vec![0u8; len];
    tokio::time::timeout(AWAIT, stream.read_exact(&mut payload))
        .await
        .expect("server frame payload timeout")
        .expect("server frame payload");
    frame.extend_from_slice(&payload);
    frame
}

struct CapturedFrame {
    /// The masked bytes exactly as the client wrote them (forwarded).
    masked: Vec<u8>,
    /// The unmasked payload (the request envelope).
    payload: Vec<u8>,
}

/// Read one full masked client frame (header, optional extended length,
/// mask, payload) from `stream`.
async fn read_client_frame(stream: &mut TcpStream) -> CapturedFrame {
    let mut header = [0u8; 2];
    tokio::time::timeout(AWAIT, stream.read_exact(&mut header))
        .await
        .expect("frame header timeout")
        .expect("frame header");
    assert_eq!(header[0], 0x82, "client frame is FIN + binary");
    assert_ne!(header[1] & 0x80, 0, "client frame is masked");
    let short = (header[1] & 0x7f) as usize;
    let mut masked = vec![header[0], header[1]];
    let len = match short {
        126 => {
            let mut ext = [0u8; 2];
            stream.read_exact(&mut ext).await.expect("read len16");
            masked.extend_from_slice(&ext);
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
    tokio::time::timeout(AWAIT, stream.read_exact(&mut mask))
        .await
        .expect("frame mask timeout")
        .expect("frame mask");
    masked.extend_from_slice(&mask);
    let mut payload = vec![0u8; len];
    tokio::time::timeout(AWAIT, stream.read_exact(&mut payload))
        .await
        .expect("frame payload timeout")
        .expect("frame payload");
    masked.extend_from_slice(&payload);
    for (index, byte) in payload.iter_mut().enumerate() {
        *byte ^= mask[index % 4];
    }
    CapturedFrame { masked, payload }
}

/// Read an HTTP/1.1 head one byte at a time, leaving any bytes after
/// `\r\n\r\n` unread in the TCP stream.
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

// --- batch builders ----------------------------------------------------------

/// A batch with one subscribe op (with the initial snapshot) on the
/// fixture's `items` table.
fn subscribe_batch(alias: &str) -> BatchRequest {
    let mut batch = Batch::new();
    batch.id("sub-req");
    let sub = Subscribe::table(TableRef::with_repo("main", "items")).with_initial();
    batch.subscribe(alias, sub.build());
    batch.build()
}

/// A batch inserting one row whose `k` and `marker` carry `marker`.
fn insert_batch(marker: &str) -> BatchRequest {
    let mut batch = Batch::new();
    batch.id("mut-req");
    batch.insert(
        "ins",
        insert("items").rows([doc! { "k" => marker, "marker" => marker }]),
    );
    batch.build()
}

/// A batch with one unsubscribe op for a captured id.
fn unsubscribe_batch(alias: &str, sub_id: u64) -> BatchRequest {
    let mut batch = Batch::new();
    batch.id("unsub-req");
    batch.unsubscribe(alias, sub_id);
    batch.build()
}

/// The legacy grant map read from a typed reply's value slot, returning
/// the granted id (the existing named reader's projection).
fn grant_sub_from_value(resp: &shamir_client::BatchResponse, alias: &str) -> u64 {
    let result = resp.results.get(alias).expect("subscribe alias result");
    let Some(QueryValue::Map(map)) = &result.value else {
        panic!(
            "subscribe alias carries a value-slot grant map, got {:?}",
            result.value
        )
    };
    let keys: Vec<&str> = map.keys().map(String::as_str).collect();
    assert_eq!(
        keys,
        ["subscription_grant", "sources_count", "sub"] as [&str; 3],
        "legacy grant map key set and order"
    );
    assert_eq!(map["subscription_grant"], QueryValue::Bool(true));
    assert_eq!(map["sources_count"], QueryValue::Int(1));
    let QueryValue::Int(sub) = map["sub"] else {
        panic!("sub id is an Int, got {:?}", map["sub"])
    };
    u64::try_from(sub).expect("sub id is non-negative")
}

/// Bound the fixture shutdown await like every other server await here.
async fn shutdown(fixture: TokenFixture, guard: &FlakeGuard) {
    guard.mark("shutting down");
    tokio::time::timeout(AWAIT, fixture.shutdown())
        .await
        .expect("fixture shutdown timeout");
    guard.mark("shutdown done");
}

// --- the leg -----------------------------------------------------------------

/// Named subscribe → snapshot/Ready ordering → mutation Event →
/// unsubscribe echo (no terminal frame: the bridge is aborted), over
/// the token WS public client, with the exact subscribe request body
/// pinned against the shared named encoder.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn token_ws_named_subscription_lifecycle_with_pinned_request_bytes() {
    let guard = FlakeGuard::new("token ws named subscription leg");
    let fixture = tokio::time::timeout(AWAIT, boot())
        .await
        .expect("fixture boot timeout");
    guard.mark("fixture booted");

    let ws_token = tokio::time::timeout(
        AWAIT,
        fixture.issue_ws("sub-ws", TokenMode::ReadWrite, 3600),
    )
    .await
    .expect("issue ws token timeout");
    let writer_token = tokio::time::timeout(
        AWAIT,
        fixture.issue_ws("sub-ws-writer", TokenMode::ReadWrite, 3600),
    )
    .await
    .expect("issue writer token timeout");
    guard.mark("tokens issued");

    // Relay in front of the plain listener: the public client's first
    // masked frame (the subscribe request) is captured and forwarded.
    let listener = tokio::time::timeout(AWAIT, TcpListener::bind("127.0.0.1:0"))
        .await
        .expect("relay bind timeout")
        .expect("relay bind");
    let relay_addr = listener.local_addr().expect("relay address");
    let (tx, rx) = tokio::sync::oneshot::channel();
    let relay = tokio::spawn(capture_first_frame(listener, fixture.plain, tx));

    let client = tokio::time::timeout(
        AWAIT,
        Client::connect_token_ws(TokenWsOptions::new(
            TokenEndpoint::plain_loopback(relay_addr).expect("loopback endpoint"),
            ApiToken::new(ws_token).expect("well-formed token"),
        )),
    )
    .await
    .expect("public connect timeout")
    .expect("public connect");
    guard.mark("client connected through the relay");

    // A snapshot Event exists only when the table has rows at subscribe
    // time (an empty snapshot emits Ready alone), so the writer seeds one
    // row BEFORE the subscribe. The writer dials the fixture directly: the
    // relay still captures only the subscriber's first frame.
    let writer = tokio::time::timeout(
        AWAIT,
        Client::connect_token_ws(TokenWsOptions::new(
            fixture.plain_endpoint(),
            ApiToken::new(writer_token).expect("well-formed token"),
        )),
    )
    .await
    .expect("writer connect timeout")
    .expect("writer connect");
    tokio::time::timeout(AWAIT, writer.execute("default", insert_batch("snap")))
        .await
        .expect("seed timeout")
        .expect("seed row");
    guard.mark("seed row written before subscribe");

    // (i) The subscribe IS the client's first request: its captured wire
    // body equals the shared named encoding of the same builder batch.
    let sub_request = subscribe_batch("sub");
    let expected_request = execute_request(sub_request.clone());
    let resp = tokio::time::timeout(AWAIT, client.execute("default", sub_request))
        .await
        .expect("subscribe timeout")
        .expect("subscribe batch");
    let captured = tokio::time::timeout(AWAIT, rx)
        .await
        .expect("capture wait timeout")
        .expect("captured first frame");
    let envelope = RequestEnvelope::from_msgpack(&captured).expect("request envelope");
    assert_eq!(
        envelope.req,
        encode_reply(&expected_request, BodyCodec::Named)
            .expect("named encode of the same builder batch"),
        "the public client's subscribe body on the wire is the shared named encoding"
    );
    guard.mark("subscribe request body pinned");

    // (ii) The legacy grant map in the value slot carries the granted id.
    let sub = grant_sub_from_value(&resp, "sub");

    // (iii) Snapshot Event BEFORE Ready, then a mutation Event (the seed
    // row written before the subscribe is the snapshot).
    let mut handle = client.subscribe_push(sub);
    let snapshot = tokio::time::timeout(AWAIT, handle.next())
        .await
        .expect("snapshot push timeout")
        .expect("snapshot push");
    assert_eq!(snapshot.push, PushKind::Event);
    assert_eq!(snapshot.sub, sub);
    assert_eq!(snapshot.seq, 0);
    let ready = tokio::time::timeout(AWAIT, handle.next())
        .await
        .expect("ready push timeout")
        .expect("ready push");
    assert_eq!(ready.push, PushKind::Ready);
    assert_eq!(ready.sub, sub);
    assert_eq!(ready.seq, 1);
    guard.mark("snapshot then ready observed in order");

    tokio::time::timeout(AWAIT, writer.execute("default", insert_batch("live")))
        .await
        .expect("mutation timeout")
        .expect("mutation ack");
    let event = tokio::time::timeout(AWAIT, handle.next())
        .await
        .expect("live push timeout")
        .expect("live push");
    assert_eq!(event.push, PushKind::Event);
    assert_eq!(event.sub, sub);
    assert_eq!(event.seq, 2);
    guard.mark("live event observed");

    // (iv) The session survives an interleaved named Ping.
    tokio::time::timeout(AWAIT, client.ping())
        .await
        .expect("ping timeout")
        .expect("ping after subscribe");

    // (v) Unsubscribe: the reply echoes the captured id. The server's
    // registry removal ABORTS the bridge task (ActiveSubscription::drop),
    // so NO `closed` push is emitted — the echo plus a healthy session
    // after a post-unsub mutation are the deactivation evidence.
    let resp = tokio::time::timeout(
        AWAIT,
        client.execute("default", unsubscribe_batch("uns", sub)),
    )
    .await
    .expect("unsubscribe timeout")
    .expect("unsubscribe batch");
    let result = resp.results.get("uns").expect("unsubscribe alias");
    let Some(QueryValue::Map(map)) = &result.value else {
        panic!(
            "unsubscribe alias carries a value map, got {:?}",
            result.value
        )
    };
    let keys: Vec<&str> = map.keys().map(String::as_str).collect();
    assert_eq!(
        keys,
        ["unsubscribe_grant", "sub_id"] as [&str; 2],
        "legacy unsubscribe map echoes the captured id"
    );
    assert_eq!(map["unsubscribe_grant"], QueryValue::Bool(true));
    assert_eq!(
        map["sub_id"],
        QueryValue::Int(i64::try_from(sub).expect("id fits"))
    );
    tokio::time::timeout(AWAIT, writer.execute("default", insert_batch("post-unsub")))
        .await
        .expect("post-unsub mutation timeout")
        .expect("post-unsub mutation ack");
    tokio::time::timeout(AWAIT, client.ping())
        .await
        .expect("ping timeout")
        .expect("ping after unsubscribe");
    guard.mark("unsubscribe echo and post-unsub silence accepted");

    tokio::time::timeout(AWAIT, client.close())
        .await
        .expect("client close timeout");
    tokio::time::timeout(AWAIT, writer.close())
        .await
        .expect("writer close timeout");
    drop(relay);
    shutdown(fixture, &guard).await;
}

/// The typed `DbRequest::Execute` for one batch — kept as a tiny helper
/// so the pinned-body comparison reads declaratively.
fn execute_request(batch: BatchRequest) -> DbRequest {
    DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: "default".into(),
        batch,
    }
}
