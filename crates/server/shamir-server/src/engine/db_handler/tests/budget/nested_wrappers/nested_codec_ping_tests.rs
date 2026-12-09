//! Body-codec byte pinning for the raw native decode path
//! (`ShamirDbHandler::handle_decoded`): the same `DbRequest::Ping` must
//! serialize identically under `BodyCodec::Named` (`rmp_serde::to_vec_named`)
//! and `BodyCodec::Numeric` (`wire_encode`, indexed-variant oracle), and the
//! typed `wire_decode` roundtrip must recover the exact `DbResponse`. A
//! non-superuser `DbRequest::Status` pins the named error-reply bytes.

use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_connect::server::conn_services::ConnectionServices;
use shamir_connect::server::session::{Session, SessionPermissions};
use shamir_db::ShamirDb;
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::wire::preflight::BodyCodec;
use shamir_query_types::wire::{DbRequest, DbResponse};
use std::sync::Arc;

use crate::byte_budget::{run_with_guard_slot, stash_serialized_response};
use crate::db_handler::handler::ShamirDbHandler;

fn session(superuser: bool) -> Session {
    Session::new(
        [0xAB; 16],
        "alice".into(),
        SessionPermissions::new(superuser, false, vec!["read_write".into()]),
        TransportKind::Tcp,
        BindingMode::TlsExporter,
        [0; 32],
        0,
    )
}

async fn handler() -> ShamirDbHandler {
    let db = ShamirDb::init_memory().await.expect("init shamir");
    ShamirDbHandler::new(Arc::new(db))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rv_codec_ping_named_reply_matches_to_vec_named_oracle() {
    let handler = handler().await;
    let bytes = handler
        .handle_decoded(
            &session(false),
            DbRequest::Ping,
            &ConnectionServices::without_push(0),
            BodyCodec::Named,
        )
        .await
        .expect("ping reply encodes");
    let expected = rmp_serde::to_vec_named(&DbResponse::Pong).expect("named oracle encodes");
    assert_eq!(bytes, expected);
    let decoded: DbResponse = rmp_serde::from_slice(&bytes).expect("decode named reply");
    assert!(matches!(decoded, DbResponse::Pong));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rv_codec_status_non_superuser_named_error_bytes_are_exact() {
    let handler = handler().await;
    let bytes = handler
        .handle_decoded(
            &session(false),
            DbRequest::Status,
            &ConnectionServices::without_push(0),
            BodyCodec::Named,
        )
        .await
        .expect("status refusal encodes");
    let expected = rmp_serde::to_vec_named(&DbResponse::Error {
        code: "permission_denied".to_string(),
        message: "status requires superuser".to_string(),
    })
    .expect("named error oracle encodes");
    assert_eq!(bytes, expected);
    let decoded: DbResponse = rmp_serde::from_slice(&bytes).expect("decode error reply");
    assert!(matches!(decoded, DbResponse::Error { ref code, .. } if code == "permission_denied"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rv_codec_ping_numeric_reply_matches_wire_encode_oracle_and_roundtrips() {
    let handler = handler().await;
    let bytes = handler
        .handle_decoded(
            &session(false),
            DbRequest::Ping,
            &ConnectionServices::without_push(0),
            BodyCodec::Numeric,
        )
        .await
        .expect("ping reply encodes");
    // Declaration order: `Pong` is variant 0 of `DbResponse` (root oracle).
    let expected = wire_encode(&DbResponse::Pong).expect("numeric oracle encodes");
    assert_eq!(bytes, expected);
    let decoded: DbResponse = wire_decode(&bytes).expect("numeric roundtrip decodes strictly");
    assert!(matches!(decoded, DbResponse::Pong));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rv_codec_numeric_ping_reply_ignores_stale_named_stash_bytes() {
    let handler = handler().await;
    // Stale Named-encoded bytes from a PREVIOUS response must never be
    // served for THIS Numeric request: the reply stash is codec-keyed and
    // one-shot, so `handle_decoded` falls through to a fresh serialize.
    let reply = run_with_guard_slot(async {
        stash_serialized_response(
            rmp_serde::to_vec_named(&DbResponse::Pong).expect("named stash bytes"),
            BodyCodec::Named,
        );
        handler
            .handle_decoded(
                &session(false),
                DbRequest::Ping,
                &ConnectionServices::without_push(0),
                BodyCodec::Numeric,
            )
            .await
            .expect("numeric ping reply encodes")
    })
    .await;
    let named = rmp_serde::to_vec_named(&DbResponse::Pong).expect("named oracle encodes");
    assert_ne!(reply, named, "stale Named stash leaked into Numeric reply");
    let numeric = wire_encode(&DbResponse::Pong).expect("numeric oracle encodes");
    assert_eq!(reply, numeric);
}
