use std::sync::Arc;

use shamir_storage::storage_in_memory::InMemoryRepo;
use shamir_storage::types::{Repo, Store};

use crate::seed::hold::SeedHold;

async fn store() -> Arc<dyn Store> {
    InMemoryRepo::new().store_get("__tx__").await.unwrap()
}

#[tokio::test]
async fn lowest_live_floor_wins_and_expired_holds_are_removed() {
    let store = store().await;
    assert_eq!(SeedHold::live_floor(&store, 0).await.unwrap(), None);
    SeedHold::new("late", 40, 100, 0)
        .save(&store)
        .await
        .unwrap();
    SeedHold::new("early", 10, 1, 0).save(&store).await.unwrap();

    assert_eq!(SeedHold::live_floor(&store, 500).await.unwrap(), Some(10));
    assert_eq!(SeedHold::live_floor(&store, 1_000).await.unwrap(), Some(40));
    assert_eq!(SeedHold::load(&store, "early").await.unwrap(), None);
    assert_eq!(SeedHold::live_floor(&store, 100_000).await.unwrap(), None);
    assert!(SeedHold::list(&store).await.unwrap().is_empty());
}

#[tokio::test]
async fn a_pull_renews_the_hold_and_reaching_the_head_releases_it() {
    let store = store().await;
    let hold = SeedHold::new("seed", 11, 160, 0);
    hold.save(&store).await.unwrap();

    // Still almost the whole lifetime left: no write.
    SeedHold::renew(&store, "seed", 15, 50, 1_000)
        .await
        .unwrap();
    assert_eq!(SeedHold::load(&store, "seed").await.unwrap(), Some(hold));

    SeedHold::renew(&store, "seed", 21, 50, 100_000)
        .await
        .unwrap();
    let renewed = SeedHold::load(&store, "seed").await.unwrap().unwrap();
    assert_eq!((renewed.floor, renewed.expires_at_ms), (21, 260_000));

    // The head itself is still to be pulled.
    SeedHold::renew(&store, "seed", 50, 50, 101_000)
        .await
        .unwrap();
    assert!(SeedHold::load(&store, "seed").await.unwrap().is_some());

    SeedHold::renew(&store, "seed", 51, 50, 102_000)
        .await
        .unwrap();
    assert_eq!(SeedHold::load(&store, "seed").await.unwrap(), None);
}

#[tokio::test]
async fn an_expired_hold_is_not_revived_and_release_reports_absence() {
    let store = store().await;
    SeedHold::new("seed", 11, 1, 0).save(&store).await.unwrap();
    SeedHold::renew(&store, "seed", 11, 50, 5_000)
        .await
        .unwrap();
    assert_eq!(SeedHold::load(&store, "seed").await.unwrap(), None);
    assert!(!SeedHold::release(&store, "seed").await.unwrap());
    SeedHold::renew(&store, "unknown", 11, 50, 0).await.unwrap();
    assert!(SeedHold::list(&store).await.unwrap().is_empty());
}
