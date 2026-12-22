//! A live bridge ends with `dictionary_mismatch` when a repository it delivers
//! under is replaced (a source, or the target of its reactive batch), and with
//! `unknown_table` when a source table is dropped and created again.

use std::sync::Arc;
use std::time::Duration;

use shamir_connect::server::conn_services::{PushRejected, PushSink};
use shamir_db::access::{principal64, Actor, ResourceMeta, ResourcePath};
use shamir_db::engine::repo::{BoxRepoFactory, RepoConfig};
use shamir_db::engine::table::TableConfig;
use shamir_db::ShamirDb;
use shamir_query_builder::batch::subscribe::SourceBuilder;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::Query;
use shamir_query_types::batch::{BatchLimits, SubBatchOp};
use shamir_query_types::subscribe::deliver_mode::DeliverMode;
use shamir_query_types::subscription_wire::{
    decode_push, decode_subscription_data, PushKind, SubscriptionData, SubscriptionPush,
};
use shamir_query_types::wire::WireFaultCode;
use tokio::sync::mpsc;

use super::super::super::bridge::{
    bridge_task, bridge_task_gated, BridgeTask, RequestActivationGate,
};
use super::super::super::registry::SubscriptionRegistry;
use super::quarantine_termination_tests::{bridge_database, write_user};

const WAIT: Duration = Duration::from_secs(5);

struct Frames(mpsc::Sender<SubscriptionPush>);

impl PushSink for Frames {
    fn try_push(&self, frame: Vec<u8>) -> Result<(), PushRejected> {
        self.0
            .try_send(decode_push(&frame).unwrap())
            .map_err(|_| PushRejected)
    }
}

async fn next(frames: &mut mpsc::Receiver<SubscriptionPush>) -> SubscriptionPush {
    tokio::time::timeout(WAIT, frames.recv())
        .await
        .expect("frame within bound")
        .expect("sender alive")
}

/// Start a bridge on `app.main.users` and wait for its `Ready`.
async fn live_bridge(db: &Arc<ShamirDb>, deliver: DeliverMode) -> mpsc::Receiver<SubscriptionPush> {
    let registry = Arc::new(SubscriptionRegistry::new());
    registry.try_reserve().unwrap();
    registry.reserve_pending(7);
    let (sender, mut frames) = mpsc::channel(32);
    tokio::spawn(bridge_task(
        7,
        db.clone(),
        "app".to_owned(),
        vec![SourceBuilder::table("users").build()],
        deliver,
        Actor::System,
        Arc::new(Frames(sender)),
        None,
        true,
        BatchLimits::default(),
        registry,
    ));
    while next(&mut frames).await.kind != PushKind::Ready {}
    frames
}

/// Drop `app.<repo>` and create it again under the same name.
async fn replace(db: &ShamirDb, repo: &str, table: &str) {
    assert!(db.remove_repo("app", repo).await.expect("drop repo"));
    let config =
        RepoConfig::new(repo, BoxRepoFactory::in_memory()).add_table(TableConfig::new(table));
    db.add_repo_as("app", config, Actor::User(principal64([0xAB; 16])))
        .await
        .expect("add repo");
}

async fn assert_ends_with_the_reason(frames: &mut mpsc::Receiver<SubscriptionPush>) {
    assert_ends_with(frames, WireFaultCode::DictionaryMismatch).await;
}

async fn assert_ends_with(frames: &mut mpsc::Receiver<SubscriptionPush>, code: WireFaultCode) {
    let reason = next(frames).await;
    assert_eq!(reason.kind, PushKind::Event);
    let data = decode_subscription_data(reason.data.as_deref().expect("reason data"))
        .expect("subscription data");
    let SubscriptionData::ReactiveError(error) = data else {
        panic!("expected the refusal before Closed, got {data:?}");
    };
    assert_eq!(error.error.code, code);
    assert_eq!(next(frames).await.kind, PushKind::Closed);
}

#[tokio::test]
async fn a_replaced_source_repository_ends_the_stream_with_its_reason() {
    let db = bridge_database().await;
    let mut frames = live_bridge(&db, DeliverMode::Records).await;

    replace(&db, "main", "users").await;
    write_user(&db, "after").await;

    assert_ends_with_the_reason(&mut frames).await;
}

#[tokio::test]
async fn a_replaced_reactive_target_ends_the_stream_with_its_reason() {
    let db = bridge_database().await;
    let config =
        RepoConfig::new("side", BoxRepoFactory::in_memory()).add_table(TableConfig::new("items"));
    db.add_repo_as("app", config, Actor::User(principal64([0xAB; 16])))
        .await
        .expect("add repo");
    db.set_resource_meta(&ResourcePath::store("app", "side"), &ResourceMeta::open())
        .await
        .expect("open side repo");
    let mut reactive = Batch::new();
    reactive.query(
        "q",
        Query::with_repo("side", "items").build().expect("query"),
    );
    let deliver = DeliverMode::Batch(SubBatchOp {
        batch: reactive.build(),
        bind: Default::default(),
    });
    let mut frames = live_bridge(&db, deliver).await;

    replace(&db, "side", "items").await;

    assert_ends_with_the_reason(&mut frames).await;
}

// Without the table check the stream delivers the new table's row under the
// old subscription.
#[tokio::test]
async fn a_replaced_source_table_ends_the_stream_with_its_reason() {
    let db = bridge_database().await;
    let mut frames = live_bridge(&db, DeliverMode::Records).await;

    assert!(db
        .drop_table("app", "main", "users")
        .await
        .expect("drop table"));
    let owner = Actor::User(principal64([0xAB; 16]));
    db.add_table_as("app", "main", "users", false, owner)
        .await
        .expect("create table");
    db.set_resource_meta(
        &ResourcePath::table("app", "main", "users"),
        &ResourceMeta::open(),
    )
    .await
    .expect("open the new table");
    write_user(&db, "after").await;

    assert_ends_with(&mut frames, WireFaultCode::UnknownTable).await;
}

fn record_incarnation(push: &SubscriptionPush) -> Option<[u8; 16]> {
    assert_eq!(push.kind, PushKind::Event);
    let data = decode_subscription_data(push.data.as_deref().expect("data")).expect("data");
    let SubscriptionData::Records(record) = data else {
        panic!("expected a record change, got {data:?}");
    };
    record.incarnation
}

#[tokio::test]
async fn a_subscriber_that_asks_is_told_the_table_incarnation() {
    let db = bridge_database().await;
    write_user(&db, "before").await;
    let users = db
        .get_db("app")
        .and_then(|database| database.get_repo("main"))
        .and_then(|repo| repo.core().table_incarnation("users"))
        .expect("the table has an incarnation")
        .0;
    let registry = Arc::new(SubscriptionRegistry::new());
    registry.try_reserve().unwrap();
    registry.reserve_pending(8);
    let (sender, mut frames) = mpsc::channel(32);
    let gate = Arc::new(RequestActivationGate::new());
    gate.release(true);
    tokio::spawn(bridge_task_gated(
        BridgeTask {
            sub_id: 8,
            db: db.clone(),
            db_name: "app".to_owned(),
            sources: vec![SourceBuilder::table("users").build()],
            deliver: DeliverMode::Records,
            actor: Actor::System,
            push: Arc::new(Frames(sender)),
            from_version: None,
            initial: true,
            query_limits: BatchLimits::default(),
            registry,
            liveness: None,
            declared: Vec::new(),
            incarnations: true,
        },
        gate,
    ));

    assert_eq!(record_incarnation(&next(&mut frames).await), Some(users));
    assert_eq!(next(&mut frames).await.kind, PushKind::Ready);
    write_user(&db, "after").await;
    assert_eq!(record_incarnation(&next(&mut frames).await), Some(users));
}
