//! S8 end-to-end leg: the Rust client's ID 8 expected-slot reader
//! (`Client::replication_status`) decodes what the real PRODUCER emits —
//! over the same loopback TCP listener, once on a numeric connection
//! (typed reply-record ID 8) and once on a named connection (the legacy
//! Direct record) — and the two decoded envelopes are equal. One paused
//! subscription with a missing profile yields the catalogue-fallback row
//! variant (no stream resolves), so BOTH producer branches' row selection
//! and the empty-catalogue form are covered without a peer database.

use std::time::Duration;

use shamir_client::{BodyCodec, Client};
use shamir_query_builder::ddl::{paused_subscription, replication_status};
use shamir_query_builder::Batch;
use shamir_query_types::admin::SeedStatusRow;
use shamir_test_diag::FlakeGuard;

use crate::common::{boot, options};

/// Bound for every await in this module.
const AWAIT: Duration = Duration::from_secs(60);

async fn close(client: Client, guard: &FlakeGuard, phase: &str) {
    guard.mark(phase);
    tokio::time::timeout(AWAIT, client.close())
        .await
        .expect("client close timeout");
}

/// `replication subscriptions` on one client, with the op built by the
/// query builder (the shell builds the SAME op through the same builder).
async fn status(
    client: &Client,
    db: &str,
    alias: &str,
) -> shamir_query_types::admin::SeedSubscriptionLiveStatus {
    tokio::time::timeout(AWAIT, client.replication_status(db, alias))
        .await
        .expect("replication_status timeout")
        .expect("the slot reader decodes the reply")
}

/// Create one paused subscription with a missing profile: the status
/// producer resolves no stream for it, so the row is the catalogue
/// fallback variant carrying the read-back record.
async fn create_paused_subscription(client: &Client, db: &str, alias: &str) {
    let mut batch = Batch::new();
    batch.id("mk-sub");
    batch.op(
        alias,
        paused_subscription("sub", "peer", "pub", "missing-prof"),
    );
    tokio::time::timeout(AWAIT, client.execute(db, batch.build()))
        .await
        .expect("create-subscription timeout")
        .expect("create subscription");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn replication_status_slot_decodes_numeric_and_named_producer_output() {
    let guard = FlakeGuard::new("s8 replication status producer->reader leg");
    let matrix = boot().await;
    guard.mark("boot done");

    let numeric = tokio::time::timeout(
        AWAIT,
        Client::connect_plain_with_body_codec(
            options(matrix.plain).with_body_codec(BodyCodec::Numeric),
        ),
    )
    .await
    .expect("numeric connect timeout")
    .expect("numeric connect");
    let named = tokio::time::timeout(AWAIT, Client::connect_plain(options(matrix.plain)))
        .await
        .expect("named connect timeout")
        .expect("named connect");
    guard.mark("clients connected");

    // DDL through the fixture's shared setup helper (db + repo + table).
    tokio::time::timeout(
        AWAIT,
        crate::common::create_db_and_items(&numeric, "status_db"),
    )
    .await
    .expect("numeric ddl timeout");
    guard.mark("ddl done");

    // EMPTY catalogue: both codecs decode the same empty envelope.
    let numeric_empty = status(&numeric, "status_db", "num").await;
    let named_empty = status(&named, "status_db", "named").await;
    guard.mark("empty status decoded both codecs");
    assert!(
        numeric_empty.subscriptions.is_empty(),
        "the empty catalogue is the legitimate empty status"
    );
    assert_eq!(
        numeric_empty, named_empty,
        "numeric and named produce the same empty envelope"
    );

    // FALLBACK row: one paused subscription with a missing profile.
    create_paused_subscription(&named, "status_db", "mk").await;
    guard.mark("subscription created");
    let numeric_one = status(&numeric, "status_db", "num").await;
    let named_one = status(&named, "status_db", "named").await;
    guard.mark("fallback status decoded both codecs");
    assert_eq!(
        numeric_one, named_one,
        "numeric and named produce the same fallback envelope"
    );
    assert_eq!(numeric_one.subscriptions.len(), 1, "one subscription row");
    let [SeedStatusRow::Catalogue(fallback)] = &numeric_one.subscriptions[..] else {
        panic!("a missing profile resolves no stream: the catalogue fallback variant");
    };
    assert_eq!(
        fallback.get("name").and_then(|value| value.as_str()),
        Some("sub"),
        "the fallback row carries the read-back record"
    );

    close(numeric, &guard, "closing numeric client").await;
    close(named, &guard, "closing named client").await;
    guard.mark("shutting down");
    tokio::time::timeout(AWAIT, matrix.shutdown())
        .await
        .expect("matrix shutdown timeout");
    guard.mark("shutdown done");
}
