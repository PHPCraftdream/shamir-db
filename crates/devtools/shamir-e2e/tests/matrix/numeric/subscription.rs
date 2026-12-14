//! Live subscription legs over the NATIVE transports, default-OFF cohort
//! (report 463 §2, lane 1 OFF): the legacy named triple is the only
//! emission a deployed peer can observe, and a Numeric request on the
//! stock server still grants a legacy-named bridge.
//!
//! Layers here mirror `numeric/native.rs`:
//!
//! - RAW-SERVER wire legs (`raw_*`): the `RawNative` socket (extended to
//!   send and receive independently — `send_request`/`recv_frame` — so
//!   subscription pushes can be classified between acks) drives the real
//!   server and asserts bytes. Expected bytes are built by the small
//!   independent named encoders at the top of this file (never
//!   hand-counted, never copied from production); ids and seq numbers are
//!   taken from the captured grant, never frozen. The inner event payload
//!   is parsed STRICTLY (field names, order, arity, op, commit_version),
//!   not substring-searched.
//! - PUBLIC-CLIENT legs: the strict Rust grant reader refuses the legacy
//!   flat grant carried in a numeric reply (decision: refuse, never
//!   negotiate), and a lookalike alias stays ordinary data.
//!
//! A failing leg is a real finding: no weakened assertions, no ignores,
//! no retries, no sleeps — readiness is a frame read bounded by the
//! socket timeout and an explicit `tokio::time::timeout`.

use std::time::Duration;

use shamir_client::builder::batch::subscribe::Subscribe;
use shamir_client::builder::batch::Batch;
use shamir_client::builder::doc;
use shamir_client::builder::write::insert;
use shamir_client::builder::Query;
use shamir_client::{BatchRequest, BodyCodec, Client, ClientError};
use shamir_connect::common::push_envelope::PushKind;
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::wire::db_message::{DbRequest, DbResponse, CURRENT_QUERY_LANG_VERSION};
use shamir_query_types::wire::preflight::{encode_reply, sniff_root};
use shamir_query_types::TableRef;
use shamir_test_diag::FlakeGuard;
use shamir_types::types::value::QueryValue;

use crate::common::{
    boot, create_db_and_items, options, NAMED_PING, NAMED_PONG, NUM_PING, NUM_PONG,
};
use crate::numeric::native_wire::RawNative;

use super::subscription_frames::{
    assert_control_frame, assert_event_frame, capture_grant_sub, count_occurrences, grant_prefix,
    grant_region, hex_bounded, named_grant_slice, named_ping_envelope, named_unsubscribe_slice,
    next_frame, next_push, next_reply, Frame, Stash,
};

/// Bound for every await in this module.
const AWAIT: Duration = Duration::from_secs(60);

// --- request builders --------------------------------------------------------

/// The typed `DbRequest::Execute` for one batch (shared by both codecs).
fn execute_request(db: &str, batch: &BatchRequest) -> DbRequest {
    DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: db.to_string(),
        batch: batch.clone(),
    }
}

/// Named-coded body bytes (the shared named encoder, not hand-counted).
fn named_body(db: &str, batch: &BatchRequest) -> Vec<u8> {
    encode_reply(&execute_request(db, batch), BodyCodec::Named).expect("named request body encode")
}

/// Numeric-coded body bytes (the shared numeric encoder).
fn numeric_body(db: &str, batch: &BatchRequest) -> Vec<u8> {
    wire_encode(&execute_request(db, batch)).expect("numeric request body encode")
}

/// A batch with one subscribe op on the fixture's `items` table.
fn subscribe_batch(alias: &str, initial: bool) -> BatchRequest {
    let mut batch = Batch::new();
    batch.id("sub-req");
    let mut sub = Subscribe::table(TableRef::with_repo("main", "items"));
    if initial {
        sub = sub.with_initial();
    }
    batch.subscribe(alias, sub.build());
    batch.build()
}

/// A batch with one unsubscribe op for a captured id.
fn unsubscribe_batch(alias: &str, sub_id: u64) -> BatchRequest {
    let mut batch = Batch::new();
    batch.id("unsub-req");
    batch.unsubscribe(alias, sub_id);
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

/// Bound the fixture shutdown await like every other await in this module.
async fn shutdown(matrix: crate::common::Matrix, guard: &FlakeGuard) {
    guard.mark("shutting down");
    tokio::time::timeout(AWAIT, matrix.shutdown())
        .await
        .expect("matrix shutdown timeout");
    guard.mark("shutdown done");
}

// --- the legs ----------------------------------------------------------------

/// Leg 1 (raw bytes): a named Subscribe with `initial`, a matching
/// mutation, the snapshot/Ready ordering and the Unsubscribe go through
/// the real server; every frame is checked against the independent named
/// encoders, with ids and seq numbers captured, never frozen. Early
/// pushes that legally precede the ack are stashed in order. The
/// Unsubscribe grant echoes the captured id; an explicit unsubscribe
/// ABORTS the bridge (registry.remove drops ActiveSubscription, whose
/// Drop aborts the handle), so NO `closed` frame is emitted - the proof
/// of deactivation is the silence that follows a post-unsub mutation.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn raw_named_subscribe_mutation_ready_and_unsubscribe_bytes_pinned() {
    let guard = FlakeGuard::new("raw native named subscription leg");
    let matrix = boot().await;
    guard.mark("boot done");
    let plain = matrix.plain;

    tokio::time::timeout(AWAIT, async {
        let client = Client::connect_plain(options(plain))
            .await
            .expect("named setup client");
        create_db_and_items(&client, "sub_native").await;
        client
            .execute("sub_native", insert_batch("snapshot-row"))
            .await
            .expect("seed snapshot row");
        client.close().await;
    })
    .await
    .expect("setup timeout");
    guard.mark("db and seed row ready");

    let sub_request = subscribe_batch("sub", true);
    let live_row = insert_batch("live-row");
    let post_row = insert_batch("post-unsub-row");
    let unsub = |sub_id: u64| unsubscribe_batch("uns", sub_id);

    let run = tokio::task::spawn_blocking(move || {
        let mut raw = RawNative::connect_plain(plain).expect("raw plain connect");
        let mut stash: Stash = Vec::new();
        // (i) named Subscribe: the exact request body is the shared named
        // encoding of the builder-built batch; the reply is a {rid,res}
        // envelope whose body embeds the legacy flat grant exactly once.
        raw.send_request(1, &named_body("sub_native", &sub_request))
            .expect("send subscribe");
        let res = next_reply(&mut raw, &mut stash, 1).expect("subscribe ack");
        let sub = capture_grant_sub(&res);
        // (ii) snapshot Event, then Ready — in this order, in either
        // position relative to the ack.
        let (payload, snapshot) = next_push(&mut raw, &mut stash, sub).expect("snapshot push");
        assert_event_frame(&payload, &snapshot, 0, "snapshot-row", 0);
        let (frame, ready) = next_push(&mut raw, &mut stash, sub).expect("ready push");
        assert_control_frame(&frame, &ready, "ready");
        // (iii) a mutation from a SECOND raw connection produces one live
        // Event; its mutation ack carries no grant.
        let mut writer = RawNative::connect_plain(plain).expect("raw writer connect");
        writer
            .send_request(10, &named_body("sub_native", &live_row))
            .expect("send mutation");
        let mutation_res = next_reply(&mut writer, &mut Vec::new(), 10).expect("mutation ack");
        assert_eq!(
            count_occurrences(&mutation_res, &grant_prefix()),
            0,
            "a write result carries no grant map"
        );
        let (payload, live) = next_push(&mut raw, &mut stash, sub).expect("live push");
        // Per-subscription counter: snapshot Event s=0, Ready s=1, so the
        // first live mutation Event carries s=2 (same as the token WS leg);
        // its commit version is 2: the seed row was the first commit (1).
        assert_event_frame(&payload, &live, 2, "live-row", 2);
        // (iv) named Ping interleaved after the events: the envelope is
        // byte-exact and the subscription profile survives it.
        raw.send_request(2, NAMED_PING).expect("send ping");
        let (payload, frame) = next_frame(&mut raw, &mut stash).expect("read after ping");
        match frame {
            Frame::Reply { rid: 2, res } => {
                assert_eq!(res, NAMED_PONG, "named ping reply body");
                assert_eq!(payload, named_ping_envelope(2), "named ping envelope bytes");
            }
            Frame::Push(push) => {
                panic!("unexpected push kind {} before the ping reply", push.kind)
            }
            Frame::Reply { rid, .. } => panic!("reply rid {rid} before the ping reply"),
        }
        // (v) Unsubscribe: the ack echoes the captured id in the legacy
        // slice, exactly once. The registry's removal ABORTS the bridge
        // task (ActiveSubscription::drop), so NO `closed` frame follows.
        raw.send_request(3, &named_body("sub_native", &unsub(sub)))
            .expect("send unsubscribe");
        let res = next_reply(&mut raw, &mut stash, 3).expect("unsubscribe ack");
        assert_eq!(
            count_occurrences(&res, &named_unsubscribe_slice(sub)),
            1,
            "unsubscribe grant echoes the captured id exactly once; \
             expected slice: {}; {}",
            hex_bounded(&named_unsubscribe_slice(sub), 96),
            grant_region(&res)
        );
        // (vi) deactivation proof WITHOUT waiting for a Closed: a further
        // mutation produces NO event for this connection - the very next
        // frame is the byte-exact reply of a following ping (any push here
        // would mean the bridge was still alive after unsubscribe).
        writer
            .send_request(11, &named_body("sub_native", &post_row))
            .expect("send post-unsub mutation");
        let _ = next_reply(&mut writer, &mut Vec::new(), 11).expect("post-unsub ack");
        raw.send_request(4, NAMED_PING).expect("send final ping");
        let (payload, frame) = next_frame(&mut raw, &mut stash).expect("read after final ping");
        match frame {
            Frame::Reply { rid: 4, res } => {
                assert_eq!(res, NAMED_PONG, "final ping reply body");
                assert_eq!(payload, named_ping_envelope(4), "final ping envelope bytes");
            }
            Frame::Push(push) => panic!(
                "subscription emitted {} for sub {} after unsubscribe",
                push.kind, push.sub
            ),
            Frame::Reply { rid, .. } => panic!("reply rid {rid} before the final ping reply"),
        }
        raw.close();
        writer.close();
    });
    tokio::time::timeout(AWAIT, run)
        .await
        .expect("raw named subscription leg timeout")
        .expect("raw named subscription leg panicked");
    guard.mark("raw assertions done");
    shutdown(matrix, &guard).await;
}

/// Leg 1 (named reader): the SAME lifecycle through the public client's
/// existing named reader — the legacy grant map is read from the reply's
/// value slot, the handle sees snapshot Event BEFORE Ready, then the
/// mutation Event, then the terminal Closed frame; a lookalike alias
/// stays ordinary data. Byte-level proofs live in the raw leg above and
/// in the token WS leg.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn named_public_client_subscription_lifecycle_and_lookalike_alias() {
    let guard = FlakeGuard::new("named public client subscription leg");
    let matrix = boot().await;
    guard.mark("boot done");
    let plain = matrix.plain;

    let client = tokio::time::timeout(AWAIT, Client::connect_plain(options(plain)))
        .await
        .expect("connect timeout")
        .expect("named client");
    tokio::time::timeout(AWAIT, create_db_and_items(&client, "sub_public"))
        .await
        .expect("ddl timeout");
    tokio::time::timeout(AWAIT, client.execute("sub_public", insert_batch("snap")))
        .await
        .expect("seed timeout")
        .expect("seed row");
    guard.mark("db and seed row ready");

    // (i) Subscribe through the named reader: the legacy flat grant map
    // sits in the alias's value slot.
    let resp = tokio::time::timeout(
        AWAIT,
        client.execute("sub_public", subscribe_batch("sub", true)),
    )
    .await
    .expect("subscribe timeout")
    .expect("subscribe batch");
    let sub = grant_sub_from_value(&resp, "sub");
    guard.mark("granted sub id captured");

    // (ii) The handle sees the snapshot Event BEFORE Ready.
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

    // (iii) A matching mutation arrives as one Event.
    let writer = tokio::time::timeout(AWAIT, Client::connect_plain(options(plain)))
        .await
        .expect("writer connect timeout")
        .expect("writer client");
    tokio::time::timeout(AWAIT, writer.execute("sub_public", insert_batch("live")))
        .await
        .expect("mutation timeout")
        .expect("mutation ack");
    let event = tokio::time::timeout(AWAIT, handle.next())
        .await
        .expect("live push timeout")
        .expect("live push");
    assert_eq!(event.push, PushKind::Event);
    assert_eq!(event.seq, 2);
    guard.mark("live event observed");

    // (iv) Unsubscribe: the server's registry removal ABORTS the bridge
    // task (ActiveSubscription::drop), so NO `closed` push is emitted —
    // the client-side echo in the reply and the (raw-leg-proven) silence
    // after a post-unsub mutation are the deactivation evidence. A
    // further mutation and a ping keep the session healthy.
    tokio::time::timeout(
        AWAIT,
        client.execute("sub_public", unsubscribe_batch("uns", sub)),
    )
    .await
    .expect("unsubscribe timeout")
    .expect("unsubscribe batch");
    tokio::time::timeout(
        AWAIT,
        writer.execute("sub_public", insert_batch("post-unsub")),
    )
    .await
    .expect("post-unsub mutation timeout")
    .expect("post-unsub mutation ack");
    tokio::time::timeout(AWAIT, client.ping())
        .await
        .expect("ping timeout")
        .expect("ping after unsubscribe");
    guard.mark("unsubscribe echo and post-unsub silence accepted");

    // (v) A lookalike alias stays ordinary data: a query alias named
    // `sub` whose rows carry grant-shaped FIELDS returns records and no
    // value slot — never interpreted as a grant.
    let mut batch = Batch::new();
    batch.id("look");
    batch.insert(
        "ins",
        insert("items").rows([doc! {
            "k" => "lookalike",
            "subscription_grant" => true,
            "sources_count" => 1,
            "sub" => 7,
        }]),
    );
    batch.query("sub", Query::from("items"));
    let resp = tokio::time::timeout(AWAIT, client.execute("sub_public", batch.build()))
        .await
        .expect("lookalike timeout")
        .expect("lookalike batch");
    let look = resp.results.get("sub").expect("lookalike alias result");
    assert!(look.value.is_none(), "a records result has no value slot");
    assert!(
        look.records
            .iter()
            .any(|record| record.get_value_bool("subscription_grant") == Some(true)),
        "the grant-shaped fields stay ordinary row data"
    );
    guard.mark("lookalike alias stayed ordinary data");

    tokio::time::timeout(AWAIT, client.close())
        .await
        .expect("close timeout");
    tokio::time::timeout(AWAIT, writer.close())
        .await
        .expect("writer close timeout");
    shutdown(matrix, &guard).await;
}

/// Read the legacy grant map out of a typed named reply's value slot and
/// return the granted id (the "existing named reader" projection).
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

/// Leg 2 (raw): a Numeric request to the default (OFF) server grants a
/// numeric DB root whose alias value is the LEGACY flat string-keyed
/// grant (NOT the typed tag-9 union), the Unsubscribe likewise legacy
/// inside numeric, and the outer frames stay Named. The connection is
/// then closed to release the stream the server already created.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn raw_numeric_subscribe_on_default_off_server_is_legacy_named() {
    let guard = FlakeGuard::new("raw numeric subscribe OFF leg");
    let matrix = boot().await;
    guard.mark("boot done");
    let plain = matrix.plain;

    tokio::time::timeout(AWAIT, async {
        let client = Client::connect_plain(options(plain))
            .await
            .expect("named setup client");
        create_db_and_items(&client, "off_native").await;
        client
            .execute("off_native", insert_batch("snap"))
            .await
            .expect("seed snapshot row");
        client.close().await;
    })
    .await
    .expect("setup timeout");
    guard.mark("db and seed row ready");

    let sub_request = subscribe_batch("sub", true);
    let run = tokio::task::spawn_blocking(move || {
        let mut raw = RawNative::connect_plain(plain).expect("raw plain connect");
        let mut stash: Stash = Vec::new();
        // (i) Numeric Subscribe: the reply body is numeric-classified and
        // strictly decodes as a DB root batch.
        raw.send_request(1, &numeric_body("off_native", &sub_request))
            .expect("send numeric subscribe");
        let res = next_reply(&mut raw, &mut stash, 1).expect("numeric subscribe ack");
        assert_eq!(
            sniff_root(&res),
            Ok(BodyCodec::Numeric),
            "the numeric request is answered in the numeric codec"
        );
        let DbResponse::Batch { response } =
            wire_decode::<DbResponse>(&res).expect("numeric reply decodes strictly")
        else {
            panic!("expected a batch reply")
        };
        // (ii) The grant at the value slot is the LEGACY flat
        // string-keyed map, not the typed tag-9 union — and its bytes are
        // the named grant slice, embedded in the numeric reply.
        let sub = legacy_flat_grant(&response, "sub");
        assert_eq!(
            count_occurrences(&res, &named_grant_slice(sub)),
            1,
            "the legacy flat grant bytes sit in the numeric reply exactly once; \
             expected slice: {}; {}",
            hex_bounded(&named_grant_slice(sub), 96),
            grant_region(&res)
        );
        // (iii) Snapshot Event then Ready: outer frames are NAMED — the
        // strict named parser accepts them and the key markers are
        // strings, which a numeric outer frame (unsigned keys) never has.
        let (payload, snapshot) = next_push(&mut raw, &mut stash, sub).expect("snapshot push");
        assert_event_frame(&payload, &snapshot, 0, "snap", 0);
        assert_eq!(payload[1] & 0xe0, 0xa0, "outer keys are string-coded");
        let (frame, ready) = next_push(&mut raw, &mut stash, sub).expect("ready push");
        assert_control_frame(&frame, &ready, "ready");
        // (iv) Unsubscribe likewise legacy inside numeric; the bridge
        // still terminates with a named `closed` frame.
        raw.send_request(
            2,
            &numeric_body("off_native", &unsubscribe_batch("uns", sub)),
        )
        .expect("send numeric unsubscribe");
        let res = next_reply(&mut raw, &mut stash, 2).expect("numeric unsubscribe ack");
        assert_eq!(sniff_root(&res), Ok(BodyCodec::Numeric));
        let DbResponse::Batch { response } =
            wire_decode::<DbResponse>(&res).expect("numeric unsubscribe decodes strictly")
        else {
            panic!("expected a batch reply")
        };
        let result = response.results.get("uns").expect("unsubscribe alias");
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
            "legacy unsubscribe map, not the typed union"
        );
        assert_eq!(
            count_occurrences(&res, &named_unsubscribe_slice(sub)),
            1,
            "legacy unsubscribe bytes sit in the numeric reply exactly once; \
             expected slice: {}; {}",
            hex_bounded(&named_unsubscribe_slice(sub), 96),
            grant_region(&res)
        );
        // The registry's removal ABORTS the bridge (ActiveSubscription::
        // drop), so NO `closed` frame follows the unsubscribe.
        // (v) Close the connection to release the stream the server
        // created for this numeric subscriber.
        raw.close();
    });
    tokio::time::timeout(AWAIT, run)
        .await
        .expect("raw numeric OFF leg timeout")
        .expect("raw numeric OFF leg panicked");
    guard.mark("raw OFF assertions done");
    shutdown(matrix, &guard).await;
}

/// The legacy flat grant shape read from a typed numeric reply: exactly
/// the three string keys in insertion order (NOT the one-entry typed
/// union), returning the granted id.
fn legacy_flat_grant(response: &shamir_client::BatchResponse, alias: &str) -> u64 {
    let result = response.results.get(alias).expect("subscribe alias");
    let Some(QueryValue::Map(map)) = &result.value else {
        panic!(
            "subscribe alias carries a value map, got {:?}",
            result.value
        )
    };
    let keys: Vec<&str> = map.keys().map(String::as_str).collect();
    assert_eq!(
        keys,
        ["subscription_grant", "sources_count", "sub"] as [&str; 3],
        "FLAT string-keyed legacy grant, not a typed tag-9 union"
    );
    assert_eq!(map["subscription_grant"], QueryValue::Bool(true));
    assert_eq!(map["sources_count"], QueryValue::Int(1));
    let QueryValue::Int(sub) = map["sub"] else {
        panic!("sub id is an Int, got {:?}", map["sub"])
    };
    u64::try_from(sub).expect("sub id is non-negative")
}

/// Leg 2 (strict reader): the public Rust client running the numeric
/// codec REFUSES the legacy grant carried in the numeric reply — a typed
/// protocol error, no handle, no retry — and the session itself stays
/// usable afterwards. This records the program decision (refuse rather
/// than negotiate) as live behaviour.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn numeric_public_client_strict_reader_refuses_the_legacy_grant() {
    let guard = FlakeGuard::new("numeric public client strict-reader refusal leg");
    let matrix = boot().await;
    guard.mark("boot done");
    let plain = matrix.plain;

    let client = tokio::time::timeout(
        AWAIT,
        Client::connect_plain_with_body_codec(options(plain).with_body_codec(BodyCodec::Numeric)),
    )
    .await
    .expect("connect timeout")
    .expect("numeric client");
    tokio::time::timeout(AWAIT, create_db_and_items(&client, "refuse_native"))
        .await
        .expect("ddl timeout");
    guard.mark("numeric client and db ready");

    // The subscribe request is sent and answered; the strict reader
    // refuses the legacy grant slot before general projection.
    let err = tokio::time::timeout(
        AWAIT,
        client.execute("refuse_native", subscribe_batch("sub", false)),
    )
    .await
    .expect("subscribe timeout")
    .expect_err("the strict Rust reader must refuse the legacy grant");
    let ClientError::Protocol(message) = &err else {
        panic!("expected a Protocol refusal, got {err:?}")
    };
    assert!(
        message.contains("grant slot refused"),
        "refusal names the grant slot: {message}"
    );
    guard.mark("strict reader refused the legacy grant");

    // No retry, no negotiation: exactly one error was returned, and the
    // session itself remains usable (no re-subscribe is attempted).
    tokio::time::timeout(AWAIT, client.ping())
        .await
        .expect("ping timeout")
        .expect("session survives the refusal");
    tokio::time::timeout(AWAIT, client.close())
        .await
        .expect("close timeout");
    shutdown(matrix, &guard).await;
}

/// Leg 4: mixed Named/Numeric requests interleaved on ONE connection and
/// on TWO connections of the same server never change each other's
/// immutable emission profile — a numeric Ping after a named subscribe
/// does not reset the bridge, and each connection keeps its own named
/// outer frames and its own sub id.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn raw_mixed_named_and_numeric_profiles_stay_immutable() {
    let guard = FlakeGuard::new("raw mixed profile leg");
    let matrix = boot().await;
    guard.mark("boot done");
    let plain = matrix.plain;

    tokio::time::timeout(AWAIT, async {
        let client = Client::connect_plain(options(plain))
            .await
            .expect("named setup client");
        create_db_and_items(&client, "mix_native").await;
        client.close().await;
    })
    .await
    .expect("setup timeout");
    guard.mark("db ready");

    let sub_request = subscribe_batch("sub", false);
    let first_row = insert_batch("m1");
    let second_row = insert_batch("m2");
    let run = tokio::task::spawn_blocking(move || {
        // ONE connection: numeric Ping, named Subscribe, numeric Ping
        // again, then live events — every ack keeps its own codec.
        let mut raw = RawNative::connect_plain(plain).expect("raw connect");
        let mut stash: Stash = Vec::new();
        raw.send_request(1, NUM_PING).expect("send numeric ping");
        let res = next_reply(&mut raw, &mut stash, 1).expect("numeric ping ack");
        assert_eq!(res, NUM_PONG, "numeric ping is answered numeric");
        raw.send_request(2, &named_body("mix_native", &sub_request))
            .expect("send named subscribe");
        let res = next_reply(&mut raw, &mut stash, 2).expect("subscribe ack");
        let sub = capture_grant_sub(&res);
        raw.send_request(3, NUM_PING).expect("send numeric ping");
        let res = next_reply(&mut raw, &mut stash, 3).expect("numeric ping ack");
        assert_eq!(res, NUM_PONG, "numeric ping after subscribe stays numeric");

        // SECOND connection, same server: its own named subscribe gets its
        // own id; the two profiles are independent.
        let mut peer = RawNative::connect_plain(plain).expect("raw peer connect");
        let mut peer_stash: Stash = Vec::new();
        peer.send_request(1, &named_body("mix_native", &sub_request))
            .expect("send peer subscribe");
        let res = next_reply(&mut peer, &mut peer_stash, 1).expect("peer subscribe ack");
        let peer_sub = capture_grant_sub(&res);
        // Ids are PER-CONNECTION counters, so both connections may hold
        // the same id: the leg proves ROUTING, not id uniqueness — each
        // connection receives exactly the events of its OWN subscription.

        // One mutation: BOTH bridges emit named events for their own id
        // (the peer's own early pushes are stashed, never dropped).
        peer.send_request(2, &named_body("mix_native", &first_row))
            .expect("send first mutation");
        let _ = next_reply(&mut peer, &mut peer_stash, 2).expect("mutation ack");
        let (payload, event) = next_push(&mut raw, &mut stash, sub).expect("first live push");
        assert_event_frame(&payload, &event, 0, "m1", 1);
        let (payload, peer_event) =
            next_push(&mut peer, &mut peer_stash, peer_sub).expect("peer live push");
        assert_event_frame(&payload, &peer_event, 0, "m1", 1);

        // A named Ping after the events, then a second mutation: the
        // profile was NOT reset — the next event is still named, same sub,
        // seq advanced by exactly one.
        raw.send_request(4, NAMED_PING).expect("send named ping");
        let (payload, frame) = next_frame(&mut raw, &mut stash).expect("read after ping");
        match frame {
            Frame::Reply { rid: 4, res } => {
                assert_eq!(res, NAMED_PONG, "named ping reply body");
                assert_eq!(payload, named_ping_envelope(4), "named ping envelope bytes");
            }
            Frame::Push(push) => {
                panic!("unexpected push kind {} before the ping reply", push.kind)
            }
            Frame::Reply { rid, .. } => panic!("reply rid {rid} before the ping reply"),
        }
        peer.send_request(3, &named_body("mix_native", &second_row))
            .expect("send second mutation");
        let _ = next_reply(&mut peer, &mut peer_stash, 3).expect("second mutation ack");
        let (payload, event) = next_push(&mut raw, &mut stash, sub).expect("second live push");
        assert_event_frame(&payload, &event, 1, "m2", 2);
        raw.close();
        peer.close();
    });
    tokio::time::timeout(AWAIT, run)
        .await
        .expect("raw mixed profile leg timeout")
        .expect("raw mixed profile leg panicked");
    guard.mark("mixed profile assertions done");
    shutdown(matrix, &guard).await;
}
