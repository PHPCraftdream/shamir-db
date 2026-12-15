//! `invalid_request` decode responses expose the typed DB error code and
//! preserve the serde diagnostic (including the malformed field/value).

use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_connect::server::conn_services::ConnectionServices;
use shamir_connect::server::dispatch::RequestHandler;
use shamir_connect::server::session::{Session, SessionPermissions};
use shamir_db::ShamirDb;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::query::Query;
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::wire::{DbRequest, DbResponse};
use std::sync::Arc;

use crate::db_handler::handler::ShamirDbHandler;
use crate::version::CURRENT_QUERY_LANG_VERSION;

fn session() -> Session {
    Session::new(
        [0xAB; 16],
        "alice".into(),
        SessionPermissions::new(false, false, vec!["read_write".into()]),
        TransportKind::Tcp,
        BindingMode::TlsExporter,
        [0; 32],
        0,
    )
}

fn encode_numeric_value(value: &serde_json::Value, out: &mut Vec<u8>) {
    match value {
        serde_json::Value::Null => rmp::encode::write_nil(out).expect("write nil"),
        serde_json::Value::Bool(value) => rmp::encode::write_bool(out, *value).expect("write bool"),
        serde_json::Value::Number(value) => {
            if let Some(value) = value.as_i64() {
                rmp::encode::write_sint(out, value).expect("write integer");
            } else if let Some(value) = value.as_u64() {
                rmp::encode::write_uint(out, value).expect("write unsigned integer");
            } else {
                rmp::encode::write_f64(out, value.as_f64().expect("JSON number"))
                    .expect("write float");
            }
        }
        serde_json::Value::String(value) => {
            rmp::encode::write_str(out, value).expect("write string");
        }
        serde_json::Value::Array(values) => {
            rmp::encode::write_array_len(out, values.len() as u32).expect("write array length");
            for value in values {
                encode_numeric_value(value, out);
            }
        }
        serde_json::Value::Object(values) => {
            rmp::encode::write_map_len(out, values.len() as u32).expect("write map length");
            for (key, value) in values {
                if let Ok(id) = key.parse::<u64>() {
                    rmp::encode::write_uint(out, id).expect("write numeric field id");
                } else {
                    rmp::encode::write_str(out, key).expect("write string map key");
                }
                encode_numeric_value(value, out);
            }
        }
    }
}

/// Encode a valid numeric Execute request, round-trip its positional maps
/// through `serde_json::Value`, mutate the numeric BatchRequest fields, and
/// re-encode the numeric body. Numeric keys: DbRequest Execute=2, batch=2;
/// BatchRequest durability=4, isolation=3, and the first unknown key=13.
fn mutated_batch_bytes(mutate: impl FnOnce(&mut serde_json::Value)) -> Vec<u8> {
    let mut b = Batch::new();
    b.id("v");
    b.query("all", Query::from("items"));
    let req = DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: "prod".into(),
        batch: b.build(),
    };
    let mut v: serde_json::Value = wire_decode(&wire_encode(&req).expect("encode valid request"))
        .expect("valid numeric request round-trips to JSON value");
    mutate(&mut v["2"]["2"]);
    let mut out = Vec::new();
    encode_numeric_value(&v, &mut out);
    out
}

fn decode_err(bytes: &[u8]) -> String {
    match wire_decode::<DbRequest>(bytes) {
        Err(e) => e.to_string(),
        Ok(_) => panic!("payload must be rejected at decode time"),
    }
}

#[test]
fn unknown_batch_key_fails_decode_and_names_the_field() {
    let bytes = mutated_batch_bytes(|batch| {
        batch["13"] = serde_json::json!(true);
    });
    let err = decode_err(&bytes);
    assert!(
        !err.is_empty(),
        "unknown key must produce a serde diagnostic, got {err:?}"
    );
    assert!(
        err.contains("13"),
        "serde detail must name offending numeric field id, got {err:?}"
    );
}

#[test]
fn typo_durability_value_fails_decode_and_names_the_value() {
    let bytes = mutated_batch_bytes(|batch| {
        batch["4"] = serde_json::json!("syncedd");
    });
    let err = decode_err(&bytes);
    assert!(
        err.contains("syncedd"),
        "bad value should be reported: {err:?}"
    );
}

#[test]
fn typo_isolation_value_fails_decode_and_names_the_value() {
    let bytes = mutated_batch_bytes(|batch| {
        batch["3"] = serde_json::json!("snapshots");
    });
    let err = decode_err(&bytes);
    assert!(
        err.contains("snapshots"),
        "bad value should be reported: {err:?}"
    );
}

/// End-to-end through the handler: a malformed batch reaches the SAME
/// `invalid_request` decode gate (never a DB-layer response).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn handler_rejects_unknown_batch_key_as_invalid_request() {
    let db = ShamirDb::init_memory().await.expect("init shamir");
    let handler = ShamirDbHandler::new(Arc::new(db));
    let session = session();

    let malformed = mutated_batch_bytes(|batch| {
        batch["13"] = serde_json::json!(true);
    });
    let response = handler
        .handle(&session, &malformed, &ConnectionServices::without_push(0))
        .await
        .expect("malformed request returns DbResponse::Error");
    let response: DbResponse = wire_decode(&response).expect("decode error response");
    assert!(
        matches!(&response, DbResponse::Error { code, message } if code == "invalid_request" && message.contains("13"))
    );
    assert_eq!(handler.decoded_request_count(), 0);
}

/// Control: the same envelope WITHOUT the mutation decodes fine and gets a
/// real DB-layer response (here: unknown_db, because `prod` was never
/// created) — proving the rejections above come from decode strictness,
/// not from the envelope being malformed overall.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn control_unmutated_batch_decodes_and_reaches_db_layer() {
    let bytes = mutated_batch_bytes(|_| {});
    assert!(wire_decode::<DbRequest>(&bytes).is_ok());

    let db = ShamirDb::init_memory().await.expect("init shamir");
    let handler = ShamirDbHandler::new(Arc::new(db));
    let res = handler
        .handle(&session(), &bytes, &ConnectionServices::without_push(0))
        .await
        .expect("valid envelope must decode");
    let res: DbResponse = wire_decode(&res).expect("decode response");
    assert!(
        matches!(&res, DbResponse::Error { code, .. } if code == "unknown_db"),
        "control batch must reach the DB layer (unknown_db), got {res:?}"
    );
    assert_eq!(handler.decoded_request_count(), 1);
}

// WIRE-DICT-2.5a — the raw native decode point now sniffs the body and decodes
// under exactly one codec. These tests call `handle_with_request_id` (the raw
// bytes entry) directly and pin the codec-preserving reply bytes.

/// A named `Ping` body is refused by the numeric-only native entrance.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn named_ping_is_refused_by_numeric_entrance() {
    let db = ShamirDb::init_memory().await.expect("init shamir");
    let handler = ShamirDbHandler::new(Arc::new(db));
    let session = session();

    let body = rmp_serde::to_vec_named(&DbRequest::Ping).expect("encode named ping");
    let response = handler
        .handle_with_request_id(&session, &body, &ConnectionServices::without_push(0), None)
        .await
        .expect("named ping refusal returns numeric error");
    let decoded: DbResponse = wire_decode(&response).expect("refusal uses numeric wire");
    assert!(
        matches!(&decoded, DbResponse::Error { code, message } if code == "invalid_request" && message.contains("numeric request required"))
    );
    assert_eq!(handler.decoded_request_count(), 0);
}

/// (b) A NUMERIC `Ping` body (the single byte `00`, a bare unsigned root)
/// answers exactly the numeric `Pong` bytes, and `wire_decode` accepts them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn numeric_ping_replies_exact_numeric_pong_bytes() {
    let db = ShamirDb::init_memory().await.expect("init shamir");
    let handler = ShamirDbHandler::new(Arc::new(db));
    let session = session();

    // Hand-derived: 0x00 is positive-fixint 0, the bare numeric `Ping` id root.
    let body: &[u8] = &[0x00];
    let response = handler
        .handle_with_request_id(&session, body, &ConnectionServices::without_push(0), None)
        .await
        .expect("numeric ping succeeds");
    let expected = wire_encode(&DbResponse::Pong).expect("encode numeric pong");
    assert_eq!(
        response, expected,
        "numeric ping must reply byte-identical numeric pong"
    );
    let decoded: DbResponse =
        wire_decode(&response).expect("numeric reply decodes under wire_decode");
    assert!(
        matches!(decoded, DbResponse::Pong),
        "numeric reply must decode to Pong, got {decoded:?}"
    );
    assert_eq!(handler.decoded_request_count(), 1);
}

/// (c) A numeric root `{99: nil}` (unknown identifier) answers a NUMERIC
/// `invalid_request` error and the counter does NOT move.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn numeric_unknown_identifier_replies_numeric_invalid_request() {
    let db = ShamirDb::init_memory().await.expect("init shamir");
    let handler = ShamirDbHandler::new(Arc::new(db));
    let session = session();

    // Hand-derived: 0x81 fixmap(1), 0x63 positive-fixint 99 (the unknown id),
    // 0xc0 nil (the payload).
    let body: &[u8] = &[0x81, 0x63, 0xc0];
    let response = handler
        .handle_with_request_id(&session, body, &ConnectionServices::without_push(0), None)
        .await
        .expect("decode failure still returns an error body");
    let decoded: DbResponse = wire_decode(&response).expect("the failure reply is numeric-encoded");
    assert!(
        matches!(&decoded, DbResponse::Error { code, .. } if code == "invalid_request"),
        "unknown numeric id must be invalid_request, got {decoded:?}"
    );
    assert_eq!(handler.decoded_request_count(), 0);
}

/// A body the sniff cannot classify answers a numeric invalid_request error.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unclassifiable_body_replies_numeric_invalid_request() {
    let db = ShamirDb::init_memory().await.expect("init shamir");
    let handler = ShamirDbHandler::new(Arc::new(db));
    let session = session();

    // Hand-derived: 0x80 is fixmap(0), an empty root map — no first key.
    let body: &[u8] = &[0x80];
    let response = handler
        .handle_with_request_id(&session, body, &ConnectionServices::without_push(0), None)
        .await
        .expect("sniff failure still returns an error body");
    let decoded: DbResponse = wire_decode(&response).expect("the failure reply is numeric-encoded");
    assert!(
        matches!(&decoded, DbResponse::Error { code, .. } if code == "invalid_request"),
        "unclassifiable body must be numeric invalid_request, got {decoded:?}"
    );
    assert_eq!(handler.decoded_request_count(), 0);
}

/// A named body is refused before named decoding and returns numeric error bytes.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn named_body_is_refused_by_numeric_entrance() {
    let db = ShamirDb::init_memory().await.expect("init shamir");
    let handler = ShamirDbHandler::new(Arc::new(db));
    let session = session();

    let mut b = Batch::new();
    b.id("v");
    b.query("all", Query::from("items"));
    let named = rmp_serde::to_vec_named(&DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: "prod".into(),
        batch: b.build(),
    })
    .expect("encode named Execute");
    let response = handler
        .handle_with_request_id(&session, &named, &ConnectionServices::without_push(0), None)
        .await
        .expect("named request refusal returns an error body");
    let decoded: DbResponse = wire_decode(&response).expect("numeric refusal response");
    assert!(
        matches!(&decoded, DbResponse::Error { code, message } if code == "invalid_request" && message.contains("numeric request required"))
    );
    assert_eq!(handler.decoded_request_count(), 0);
}
