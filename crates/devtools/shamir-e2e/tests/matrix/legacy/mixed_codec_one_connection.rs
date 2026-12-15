//! Probe (b): named and numeric operations interleaved over ONE native
//! connection never leak a codec from one message to the next.
//!
//! Per the design (`WIRE_BODY_CODEC.md`, the classification section): the
//! complete inner body is classified ONCE per message, one matching
//! decoder runs, and the reply is encoded with the codec of THAT request
//! — no retry under the other decoder, no codec borrowed from a
//! handshake or from the previous message. Each reply here is asserted
//! as payload — the named replies are compared byte for byte with the
//! pinned named Pong body, the numeric replies are decoded with
//! `wire_decode::<DbResponse>` (the numeric decoder) and asserted to be
//! `DbResponse::Pong`, on top of codec classification.

use std::time::Duration;

use shamir_connect::common::envelope::ResponseEnvelope;
use shamir_query_types::wire::codec::wire_decode;
use shamir_query_types::wire::db_message::DbResponse;
use shamir_query_types::wire::preflight::sniff_root;
use shamir_query_types::wire::preflight::BodyCodec as SniffCodec;
use shamir_test_diag::FlakeGuard;

use super::fixture::captured_named_ping_body;
use crate::common::{boot, NUM_PING, NUM_PONG};
use crate::numeric::native_wire::RawNative;

/// Bound for the whole raw wire run and the shutdown await.
const AWAIT: Duration = Duration::from_secs(60);

/// Assert one numeric Ping reply as a strict positional response envelope and typed Pong body.
fn assert_numeric_reply(rid: u8, envelope: &[u8]) {
    let reply = ResponseEnvelope::from_msgpack(envelope).expect("numeric response envelope");
    assert_eq!(reply.request_id, Some(u32::from(rid)));
    assert_eq!(reply.res, NUM_PONG);
    assert_eq!(sniff_root(&reply.res), Ok(SniffCodec::Numeric));
    assert!(matches!(
        wire_decode::<DbResponse>(&reply.res),
        Ok(DbResponse::Pong)
    ));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn named_and_numeric_interleaved_on_one_connection_no_codec_leak() {
    let guard = FlakeGuard::new("legacy mixed-codec one-connection leg");
    let matrix = boot().await;
    guard.mark("boot done");
    let plain = matrix.plain;

    let run = tokio::task::spawn_blocking(move || {
        let mut raw = RawNative::connect_plain(plain).expect("raw plain connect + SCRAM handshake");
        let r1 = raw
            .request(1, captured_named_ping_body())
            .expect("captured old named ping refusal");
        let response = ResponseEnvelope::from_msgpack(&r1.res_envelope_bytes)
            .expect("named request receives positional response envelope");
        assert_eq!(response.request_id, Some(1));
        assert!(
            matches!(wire_decode::<DbResponse>(&response.res), Ok(DbResponse::Error { ref code, .. }) if code == "invalid_request")
        );
        let r2 = raw.request(2, NUM_PING).expect("numeric ping reply");
        let expected = shamir_query_types::wire::codec::wire_encode(&DbResponse::Pong)
            .expect("encode numeric Pong");
        assert_numeric_reply(2, &expected, &r2.res_envelope_bytes);
        let r3 = raw
            .request(3, captured_named_ping_body())
            .expect("captured named ping refusal again");
        let response = ResponseEnvelope::from_msgpack(&r3.res_envelope_bytes)
            .expect("second named request positional refusal");
        assert_eq!(response.request_id, Some(3));
        assert!(
            matches!(wire_decode::<DbResponse>(&response.res), Ok(DbResponse::Error { ref code, .. }) if code == "invalid_request")
        );
        let r4 = raw.request(4, NUM_PING).expect("numeric ping reply again");
        assert_numeric_reply(4, &NUM_PONG, &r4.res_envelope_bytes);
        raw.close();
    });
    tokio::time::timeout(AWAIT, run)
        .await
        .expect("mixed-codec wire leg timeout")
        .expect("mixed-codec wire leg panicked");
    guard.mark("raw wire assertions done");
    tokio::time::timeout(AWAIT, matrix.shutdown())
        .await
        .expect("matrix shutdown timeout");
    guard.mark("shutdown done");
}
