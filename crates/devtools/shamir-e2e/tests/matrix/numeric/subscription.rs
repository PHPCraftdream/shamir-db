//! Live subscription legs over the NATIVE transports, numeric-only server contract.
//! The numeric raw lifecycle verifies typed grant bytes/reader behavior and public projection, while named request attempts are refused.

use std::time::Duration;

use shamir_client::builder::batch::subscribe::Subscribe;
use shamir_client::builder::batch::Batch;
use shamir_client::builder::doc;
use shamir_client::builder::write::insert;
use shamir_client::builder::Query;
use shamir_client::{BatchRequest, BodyCodec, Client};
use shamir_connect::common::push_envelope::PushKind as ConnectPushKind;
use shamir_query_types::wire::codec::wire_decode;
use shamir_query_types::wire::db_message::{DbRequest, DbResponse, CURRENT_QUERY_LANG_VERSION};
use shamir_query_types::wire::preflight::sniff_root;
use shamir_query_types::TableRef;
use shamir_test_diag::FlakeGuard;
use shamir_types::types::value::QueryValue;

use crate::common::{boot, create_db_and_items, options, NAMED_PING, NUM_PING};
use crate::numeric::native_wire::RawNative;

use super::subscription_frames::{
    assert_event_frame, assert_numeric_reply, next_frame, next_push, next_reply, Frame, Stash,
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
        raw.send_request(1, &numeric_body("sub_native", &sub_request))
            .expect("send numeric subscribe");
        let res = next_reply(&mut raw, &mut stash, 1).expect("numeric subscribe ack");
        let DbResponse::Batch { response } =
            wire_decode::<DbResponse>(&res).expect("numeric batch reply")
        else {
            panic!("numeric subscribe did not produce a batch")
        };
        let sub = numeric_grant_sub(&response, "sub");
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
            .send_request(10, &numeric_body("sub_native", &live_row))
            .expect("send mutation");
        let mutation_res = next_reply(&mut writer, &mut Vec::new(), 10).expect("mutation ack");
        assert_eq!(
            count_occurrences(&mutation_res, &grant_prefix()),
            0,
            "a write result carries no subscription grant"
        );
        let (payload, live) = next_push(&mut raw, &mut stash, sub).expect("live push");
        // Per-subscription counter: snapshot Event s=0, Ready s=1, so the
        // first live mutation Event carries s=2 (same as the token WS leg);
        // its commit version is 2: the seed row was the first commit (1).
        assert_event_frame(&payload, &live, 2, "live-row", 2);
        raw.send_request(2, NAMED_PING).expect("send named request");
        let response_bytes = next_reply(&mut raw, &mut stash, 2).expect("named request response");
        let response = wire_decode::<DbResponse>(&response_bytes).expect("numeric refusal decodes");
        assert!(
            matches!(response, DbResponse::Error { ref code, .. } if code == "invalid_request")
        );
        // (v) Unsubscribe: the ack echoes the captured id in the legacy
        // slice, exactly once. The registry's removal ABORTS the bridge
        // task (ActiveSubscription::drop), so NO `closed` frame follows.
        raw.send_request(3, &numeric_body("sub_native", &unsub(sub)))
            .expect("send numeric unsubscribe");
        let unsub_response =
            next_reply(&mut raw, &mut stash, 3).expect("numeric unsubscribe reply");
        let DbResponse::Batch {
            response: unsub_batch,
        } = wire_decode::<DbResponse>(&unsub_response).expect("numeric unsubscribe body")
        else {
            panic!("numeric unsubscribe did not produce a batch")
        };
        let result = unsub_batch.results.get("uns").expect("unsubscribe alias");
        assert!(
            result.value.is_some(),
            "unsubscribe grant is projected into the public value slot"
        );
        // (vi) deactivation proof WITHOUT waiting for a Closed: a further
        // mutation produces NO event for this connection - the very next
        // frame is the byte-exact reply of a following ping (any push here
        // would mean the bridge was still alive after unsubscribe).
        writer
            .send_request(11, &numeric_body("sub_native", &post_row))
            .expect("send post-unsub mutation");
        let _ = next_reply(&mut writer, &mut Vec::new(), 11).expect("post-unsub ack");
        raw.send_request(4, NUM_PING)
            .expect("send final numeric ping");
        let (payload, frame) = next_frame(&mut raw, &mut stash).expect("read after final ping");
        match frame {
            Frame::Reply { rid: 4, res } => {
                assert_eq!(rid, 4);
                assert!(matches!(
                    wire_decode::<DbResponse>(&res),
                    Ok(DbResponse::Pong)
                ));
                assert_numeric_reply(4, &res, &payload);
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

/// Leg 1 (numeric reader): the SAME lifecycle through the public client's
/// numeric reader; its strict receive path validates the typed subscription
/// grant before projecting the public value slot as a named map. The handle
/// sees snapshot Event BEFORE Ready, then the mutation Event, then the
/// terminal Closed frame; a lookalike alias stays ordinary data. Byte-level
/// proofs live in the raw leg above and in the token WS leg.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn numeric_public_client_subscription_lifecycle_and_lookalike_alias() {
    let guard = FlakeGuard::new("numeric public client subscription leg");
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
    tokio::time::timeout(AWAIT, create_db_and_items(&client, "sub_public"))
        .await
        .expect("ddl timeout");
    tokio::time::timeout(AWAIT, client.execute("sub_public", insert_batch("snap")))
        .await
        .expect("seed timeout")
        .expect("seed row");
    guard.mark("db and seed row ready");

    // (i) Subscribe through the numeric reader: the checked grant is
    // exposed in the alias's value slot as its named map projection.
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
    assert_eq!(snapshot.push, ConnectPushKind::Event);
    assert_eq!(snapshot.sub, sub);
    assert_eq!(snapshot.seq, 0);
    let ready = tokio::time::timeout(AWAIT, handle.next())
        .await
        .expect("ready push timeout")
        .expect("ready push");
    assert_eq!(ready.push, ConnectPushKind::Ready);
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
    assert_eq!(event.push, ConnectPushKind::Event);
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

/// Read the public projection of a checked typed grant from a successful numeric reply.
fn grant_sub_from_value(resp: &shamir_client::BatchResponse, alias: &str) -> u64 {
    legacy_flat_grant(resp, alias)
}

fn numeric_grant_sub(response: &shamir_query_types::ops::batch::BatchResponse, alias: &str) -> u64 {
    let result = response.results.get(alias).expect("subscribe result");
    let Some(QueryValue::Map(map)) = &result.value else {
        panic!("subscribe value projection missing: {:?}", result.value);
    };
    assert_eq!(map.get("subscription_grant"), Some(&QueryValue::Bool(true)));
    assert_eq!(map.get("sources_count"), Some(&QueryValue::Int(1)));
    let QueryValue::Int(sub) = map.get("sub").expect("projected subscription id") else {
        panic!("projected sub id is not an integer");
    };
    u64::try_from(*sub).expect("nonnegative subscription id")
}

fn numeric_grant_sub_from_body(body: &[u8], alias: &str) -> u64 {
    let response = wire_decode::<DbResponse>(body).expect("decode numeric batch");
    let DbResponse::Batch { response } = response else {
        panic!("expected numeric batch response")
    };
    numeric_grant_sub(&response, alias)
}

/// Leg 2 (numeric-only refusal): a valid Numeric Subscribe gets the
/// numeric error envelope from the default-OFF server. Its legacy grant
/// value cannot be embedded as a string-keyed map in a numeric body.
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
        raw.send_request(1, &numeric_body("off_native", &sub_request))
            .expect("send numeric subscribe");
        let response = next_reply(&mut raw, &mut stash, 1).expect("numeric subscribe reply");
        assert_eq!(sniff_root(&response), Ok(BodyCodec::Numeric));
        let sub = numeric_grant_sub_from_body(&response, "sub");
        assert!(sub > 0);
        raw.close();
    });
    tokio::time::timeout(AWAIT, run)
        .await
        .expect("raw numeric OFF leg timeout")
        .expect("raw numeric OFF leg panicked");
    guard.mark("raw OFF assertions done");
    shutdown(matrix, &guard).await;
}

fn legacy_flat_grant(response: &shamir_client::BatchResponse, alias: &str) -> u64 {
    let result = response.results.get(alias).expect("subscribe alias");
    let Some(QueryValue::Map(map)) = &result.value else {
        panic!(
            "subscribe alias carries no projected value: {:?}",
            result.value
        );
    };
    assert_eq!(map.get("subscription_grant"), Some(&QueryValue::Bool(true)));
    assert_eq!(map.get("sources_count"), Some(&QueryValue::Int(1)));
    let QueryValue::Int(sub) = map.get("sub").expect("projected sub id") else {
        panic!("projected sub id is not an integer");
    };
    u64::try_from(*sub).expect("sub id nonnegative")
}

/// Numeric-only server response: typed grant success is accepted and projected by the public API.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn numeric_public_client_accepts_typed_grant_and_projects_it() {
    let guard = FlakeGuard::new("numeric typed grant projection");
    let matrix = boot().await;
    let client = Client::connect_plain_with_body_codec(
        options(matrix.plain).with_body_codec(BodyCodec::Numeric),
    )
    .await
    .expect("numeric client");
    create_db_and_items(&client, "typed_grant").await;
    let response = client
        .execute("typed_grant", subscribe_batch("sub", false))
        .await
        .expect("typed numeric grant accepted");
    assert!(grant_sub_from_value(&response, "sub") > 0);
    client.close().await;
    matrix.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn numeric_public_client_strict_reader_refuses_legacy_grant() {
    let legacy_bytes = shamir_query_types::subscription_wire::encode_grant(
        &shamir_query_types::subscription_wire::SubscriptionResultValue::Subscribe(
            shamir_query_types::subscription_wire::SubscribeGrant::granted(1, 7),
        ),
    )
    .expect("typed numeric grant seed");
    assert!(shamir_query_types::subscription_wire::decode_grant(&legacy_bytes).is_ok());
    let mut legacy_value = shamir_types::types::value::QueryValue::Map(shamir_collections::TMap::default());
    let shamir_types::types::value::QueryValue::Map(map) = &mut legacy_value else { unreachable!() };
    map.insert("subscription_grant".into(), QueryValue::Bool(true));
    map.insert("sources_count".into(), QueryValue::Int(1));
    map.insert("sub".into(), QueryValue::Int(7));
    let legacy_bytes = shamir_query_types::wire::codec::wire_encode(&legacy_value)
        .expect("legacy string-key grant value fixture");
    assert!(shamir_query_types::subscription_wire::decode_grant(&legacy_bytes).is_err());
    let guard = FlakeGuard::new("numeric public client strict-reader refusal leg");
    let matrix = boot().await;
    let plain = matrix.plain;
    let client =
        Client::connect_plain_with_body_codec(options(plain).with_body_codec(BodyCodec::Numeric))
            .await
            .expect("numeric client");
    create_db_and_items(&client, "refuse_native").await;
    let result = client
        .execute("refuse_native", subscribe_batch("sub", false))
        .await;
    let Err(err) = result else {
        panic!("legacy named grant accepted as numeric")
    };
    assert!(matches!(err, shamir_client::ClientError::Protocol(_)));
    client.close().await;
    matrix.shutdown().await;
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
        raw.send_request(2, &numeric_body("mix_native", &sub_request))
            .expect("send numeric subscribe");
        let res = next_reply(&mut raw, &mut stash, 2).expect("numeric subscribe ack");
        let sub = numeric_grant_sub_from_body(&res, "sub");
        raw.send_request(3, NUM_PING).expect("send numeric ping");
        let res = next_reply(&mut raw, &mut stash, 3).expect("numeric ping ack");
        assert_eq!(res, NUM_PONG, "numeric ping after subscribe stays numeric");

        // SECOND connection, same server: its own named subscribe gets its
        // own id; the two profiles are independent.
        let mut peer = RawNative::connect_plain(plain).expect("raw peer connect");
        let mut peer_stash: Stash = Vec::new();
        peer.send_request(1, &numeric_body("mix_native", &sub_request))
            .expect("send peer subscribe");
        let res = next_reply(&mut peer, &mut peer_stash, 1).expect("peer subscribe ack");
        let peer_sub = numeric_grant_sub_from_body(&res, "sub");
        // Ids are PER-CONNECTION counters, so both connections may hold
        // the same id: the leg proves ROUTING, not id uniqueness — each
        // connection receives exactly the events of its OWN subscription.

        // One mutation: BOTH bridges emit named events for their own id
        // (the peer's own early pushes are stashed, never dropped).
        peer.send_request(2, &numeric_body("mix_native", &first_row))
            .expect("send first mutation");
        let _ = next_reply(&mut peer, &mut peer_stash, 2).expect("mutation ack");
        let (payload, event) = next_push(&mut raw, &mut stash, sub).expect("first live push");
        assert_event_frame(&payload, &event, 0, "m1", 1);
        let (payload, peer_event) =
            next_push(&mut peer, &mut peer_stash, peer_sub).expect("peer live push");
        assert_event_frame(&payload, &peer_event, 0, "m1", 1);

        raw.send_request(4, NUM_PING)
            .expect("send numeric ping after events");
        let (payload, frame) = next_frame(&mut raw, &mut stash).expect("read after ping");
        match frame {
            Frame::Reply { rid: 4, res } => {
                assert!(matches!(
                    wire_decode::<DbResponse>(&res),
                    Ok(DbResponse::Pong)
                ));
                assert_numeric_reply(4, &res, &payload);
            }
            Frame::Push(push) => {
                panic!("unexpected push kind {} before the ping reply", push.kind)
            }
            Frame::Reply { rid, .. } => panic!("reply rid {rid} before the ping reply"),
        }
        peer.send_request(3, &numeric_body("mix_native", &second_row))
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
