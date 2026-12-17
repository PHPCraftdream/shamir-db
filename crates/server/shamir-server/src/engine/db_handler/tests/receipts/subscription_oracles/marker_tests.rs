//! Oracle set 3 (brief 464) — nested and TxBatch subscribe markers are
//! never live handles: a subscribe inside a sub-batch body and a
//! subscribe executed inside an interactive transaction (`TxBatch`)
//! reserve no slot, spawn no bridge and carry no subscription id.

use std::time::Duration;

use shamir_collections::TMap;
use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_connect::server::session::{Session, SessionPermissions};
use shamir_db::types::common::new_map;
use shamir_db::types::value::QueryValue;
use shamir_query_builder::batch::subscribe::Subscribe;
use shamir_query_builder::batch::Batch;
use shamir_query_types::batch::BatchResponse;
use shamir_query_types::ops::write::operand::DVal;
use shamir_query_types::ops::write::operand::DVal;
use shamir_query_types::ops::write::operand::DVal;
use shamir_query_types::ops::write::operand::DVal;
use shamir_query_types::read::query_result::QueryResultValue;
use shamir_query_types::read::query_result::QueryResultValue;
use shamir_query_types::read::query_result::QueryResultValue;
use shamir_query_types::read::query_result::QueryResultValue;
use shamir_query_types::read::OpSlot;
use shamir_query_types::read::OpSlot;
use shamir_query_types::read::OpSlot;
use shamir_query_types::read::OpSlot;
use shamir_query_types::read::QueryResult;
use shamir_query_types::wire::preflight::BodyCodec;
use shamir_query_types::wire::{DbResponse, CURRENT_QUERY_LANG_VERSION};

use crate::db_handler::handler::ShamirDbHandler;
use crate::db_handler::subscribe_handler::{
    activate_subscriptions, ActivationRequest, CohortSelector,
};
use crate::db_handler::tests::handlers::subscribe_handler_tests::sub_db_with_cap;
use crate::subscriptions::SubscriptionRegistry;

fn admin_session(seed: u8) -> Session {
    Session::new(
        [seed; 16],
        "admin".into(),
        SessionPermissions::new(true, false, vec![]),
        TransportKind::Tcp,
        BindingMode::TlsExporter,
        [0; 32],
        0,
    )
}

fn response_with_results(entries: Vec<(&str, Option<QueryValue>)>) -> BatchResponse {
    let mut results: TMap<String, QueryResult> = Default::default();
    for (alias, value) in entries {
        results.insert(
            alias.to_string(),
            QueryResult {
                value,
                ..Default::default()
            },
        );
    }
    BatchResponse {
        id: 1,
        results: remap_slots(results),
        execution_plan: vec![],
        edge_provenance: Default::default(),
        execution_time_us: 5,
        transaction: None,
        interner_delta: Default::default(),
    }
}

/// The engine's subscribe grant marker WITHOUT a subscription id.
fn marker_without_sub() -> QueryValue {
    let mut map = new_map();
    map.insert("subscription_grant".to_string(), QueryValue::Bool(true));
    map.insert("sources_count".to_string(), QueryValue::Int(1));
    QueryValue::Map(map)
}

#[tokio::test]
async fn nested_sub_batch_subscribe_is_a_marker_never_a_live_handle() {
    let (db, registry, conn) = sub_db_with_cap(SubscriptionRegistry::new().cap()).await;
    let mut batch = Batch::new();
    let mut inner = Batch::new();
    inner.subscribe("inner_s", Subscribe::table("users").build());
    batch.sub_batch_no_bind("nested", inner.build());
    let request = batch.build();
    let mut response = response_with_results(vec![("nested", Some(marker_without_sub()))]);
    let activation = activate_subscriptions(
        ActivationRequest {
            conn: &conn,
            db: &db,
            db_name: "test_db",
            batch: &request,
            actor: shamir_db::access::Actor::System,
            codec: BodyCodec::Numeric,
            selector: CohortSelector::DEFAULT,
        },
        &mut response,
    )
    .await;
    assert!(
        !activation.failed(),
        "a nested subscribe to an existing table does not deny the request"
    );
    assert!(
        activation.grants().is_empty(),
        "a nested subscribe marker produces no grant leaf"
    );
    assert_eq!(
        registry.count(),
        0,
        "a nested subscribe marker reserves no slot and spawns no bridge"
    );
    let value = response.results[&OpSlot(0)]
        .value
        .as_ref()
        .expect("value present");
    let QueryResultValue::Call(DVal::Map(map)) = value else {
        panic!("the alias value stays the marker map");
    };
    assert!(
        map.get("sub").is_none(),
        "no live subscription id is injected into a nested alias"
    );
}

fn on_big_stack<F, Fut>(body: F)
where
    F: FnOnce() -> Fut + Send + 'static,
    Fut: std::future::Future<Output = ()>,
{
    std::thread::Builder::new()
        .stack_size(64 * 1024 * 1024)
        .spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("test runtime")
                .block_on(
                    async move { tokio::time::timeout(Duration::from_secs(30), body()).await },
                )
                .expect("test exceeded 30-second timeout")
        })
        .expect("spawn test thread")
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
}

#[test]
fn tx_batch_subscribe_is_a_marker_never_a_live_handle() {
    on_big_stack(|| async { tx_batch_subscribe_body().await });
}

async fn tx_batch_subscribe_body() {
    let session = admin_session(32);
    let (db, registry, _conn) = sub_db_with_cap(SubscriptionRegistry::new().cap()).await;
    let handler = ShamirDbHandler::new(db.clone());
    let DbResponse::TxOpened { tx_handle, .. } = handler
        .tx_begin(
            &session,
            CURRENT_QUERY_LANG_VERSION,
            "test_db",
            "main",
            None,
        )
        .await
    else {
        panic!("the transaction opens");
    };
    let mut batch = Batch::new();
    batch.subscribe("s", Subscribe::table("users").build());
    let response = handler
        .tx_execute(
            &session,
            CURRENT_QUERY_LANG_VERSION,
            "test_db",
            tx_handle,
            batch.build(),
        )
        .await;
    let DbResponse::TxBatch { response } = response else {
        panic!("the tx execute replies with the TxBatch shape");
    };
    let value = response.results[&OpSlot(0)]
        .value
        .as_ref()
        .expect("grant marker value");
    let QueryResultValue::Call(DVal::Map(map)) = value else {
        panic!("the engine produced the subscribe grant marker");
    };
    assert_eq!(
        map.get("subscription_grant"),
        Some(&QueryValue::Bool(true)),
        "the marker is present"
    );
    assert_eq!(map.get("sources_count"), Some(&QueryValue::Int(1)));
    assert!(
        map.get("sub").is_none(),
        "a TxBatch marker never carries a live handle"
    );
    assert_eq!(
        registry.count(),
        0,
        "a subscribe inside a TxBatch reserves no slot"
    );
}
