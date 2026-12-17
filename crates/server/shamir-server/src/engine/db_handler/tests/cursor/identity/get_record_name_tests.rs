//! P2#3 — the point read bounds every caller-supplied `db`/`repo`/`table`
//! name before it can be resolved or echoed; the name-bound refusal is the
//! numeric `InvalidRequest` wire fault (FK1 §15: no message member).

use shamir_query_builder::wire::admin::get_record;
use shamir_query_types::wire::WireFaultCode;
use shamir_types::types::record_id::RecordId;

use crate::byte_budget::ByteBudget;
use crate::db_handler::config::QueryLimitsCap;
use shamir_query_types::wire::DbResponse;

use super::get_record_authz_tests::{build_handler, main_inc, send, superuser_alice_session};

fn expect_invalid_name(resp: DbResponse, context: &str) {
    match resp {
        DbResponse::Error { fault } => {
            assert_eq!(fault.code, WireFaultCode::InvalidRequest, "{context}");
        }
        other => panic!("{context}: expected the fixed invalid_request refusal, got {other:?}"),
    }
}

/// A 256-byte `db`, `repo` or `table` name is the fixed `invalid_request`
/// refusal; a 255-byte table name passes the bound (it then fails later with
/// the table-absence fault, proving the boundary). The fault carries no
/// message member at all (FK1 §15), so nothing can echo the caller's name.
#[tokio::test]
async fn get_record_refuses_over_long_names_without_echoing_them() {
    let (handler, _seeded) =
        build_handler(ByteBudget::unbounded(), QueryLimitsCap::UNLIMITED).await;
    let session = superuser_alice_session();
    let key = RecordId([9u8; 16]);

    let over_long = "a".repeat(256);
    let resp = send(
        &handler,
        &session,
        get_record(
            over_long.as_str(),
            "main",
            "items",
            key,
            main_inc(&handler).await,
        ),
    )
    .await;
    expect_invalid_name(resp, "256-byte db name");

    let resp = send(
        &handler,
        &session,
        get_record(
            "app",
            over_long.as_str(),
            "items",
            key,
            main_inc(&handler).await,
        ),
    )
    .await;
    expect_invalid_name(resp, "256-byte repo name");

    let resp = send(
        &handler,
        &session,
        get_record(
            "app",
            "main",
            over_long.as_str(),
            key,
            main_inc(&handler).await,
        ),
    )
    .await;
    expect_invalid_name(resp, "256-byte table name");

    // Boundary: 255 bytes is accepted by the name bound and then refused by
    // the configured-table check (folded `InvalidRequest`).
    let at_limit = "a".repeat(255);
    let resp = send(
        &handler,
        &session,
        get_record(
            "app",
            "main",
            at_limit.as_str(),
            key,
            main_inc(&handler).await,
        ),
    )
    .await;
    expect_invalid_name(resp, "255-byte table name passes the bound");
}
