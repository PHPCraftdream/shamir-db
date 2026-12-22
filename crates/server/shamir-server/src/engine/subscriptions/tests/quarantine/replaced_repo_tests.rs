//! A live bridge ends with `dictionary_mismatch` when a repository it delivers
//! under is replaced: a source, or the target of its reactive batch.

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

use super::super::super::bridge::bridge_task;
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
    let reason = next(frames).await;
    assert_eq!(reason.kind, PushKind::Event);
    let data = decode_subscription_data(reason.data.as_deref().expect("reason data"))
        .expect("subscription data");
    let SubscriptionData::ReactiveError(error) = data else {
        panic!("expected the refusal before Closed, got {data:?}");
    };
    assert_eq!(error.error.code, WireFaultCode::DictionaryMismatch);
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
