use std::time::Duration;

use shamir_storage::types::Repo;
use tokio::runtime::Builder;

use crate::engine::repo::{BoxRepo, BoxRepoFactory, RepoConfig};
use crate::engine::table::TableConfig;
use crate::engine::tx::IsolationLevel;
use crate::shamir_db::ShamirDb;
use crate::types::value::InnerValue;

use super::support::{open, write_row};

async fn database_with_table(root: &std::path::Path) -> ShamirDb {
    let db = open(root).await;
    db.create_db("app").await.unwrap();
    let factory = BoxRepoFactory::fjall_raw(root.join("app").join("main"));
    let config = RepoConfig::new("main", factory).add_table(TableConfig::new("items"));
    db.add_repo("app", config).await.unwrap();
    db
}

async fn any_listed(backing: &BoxRepo, stores: &[String]) -> bool {
    let listed = backing.stores_list().await.unwrap();
    stores.iter().any(|store| listed.contains(store))
}

async fn all_leave(backing: &BoxRepo, stores: &[String]) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    while any_listed(backing, stores).await {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the dropped table's stores were never removed"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn drop_table_removes_its_stores_once_unused() {
    let temp = tempfile::tempdir().unwrap();
    let db = database_with_table(temp.path()).await;
    let ids = write_row(&db, "main", "items").await;
    let repo = db.get_db("app").unwrap().get_repo("main").unwrap();
    let stores = repo.table_stores("items");
    let backing = repo.seed_backing_repo();
    let reader = repo.get_table("items").await.unwrap();

    assert!(db.drop_table("app", "main", "items").await.unwrap());
    // Longer than several removal retries.
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(any_listed(&backing, &stores).await);
    assert!(reader.get_many(&ids).await.unwrap()[0].is_some());
    drop(reader);

    all_leave(&backing, &stores).await;
}

#[test]
fn a_dropped_tables_stores_are_removed_at_the_next_start() {
    let temp = tempfile::tempdir().unwrap();
    let runtime = Builder::new_current_thread().enable_all().build().unwrap();
    let (reader, stores) = runtime.block_on(async {
        let db = database_with_table(temp.path()).await;
        write_row(&db, "main", "items").await;
        let repo = db.get_db("app").unwrap().get_repo("main").unwrap();
        let stores = repo.table_stores("items");
        let reader = repo.get_table("items").await.unwrap();
        assert!(db.drop_table("app", "main", "items").await.unwrap());
        (reader, stores)
    });
    // The server dies before the removal: nothing runs after `block_on`.
    {
        let _context = runtime.enter();
        drop(reader);
    }
    drop(runtime);

    let runtime = Builder::new_current_thread().enable_all().build().unwrap();
    runtime.block_on(async {
        let db = open(temp.path()).await;
        let repo = db.get_db("app").unwrap().get_repo("main").unwrap();
        all_leave(&repo.seed_backing_repo(), &stores).await;
    });
}

async fn listed_drops(db: &ShamirDb) -> Vec<String> {
    let records = db.system_store().dropped_tables_of(("app", "main")).await;
    records
        .unwrap()
        .into_iter()
        .map(|table| table.name)
        .collect()
}

/// The list holds the tables the journal still writes about, not every table
/// ever dropped.
#[tokio::test]
async fn the_list_of_dropped_tables_stays_small() {
    let temp = tempfile::tempdir().unwrap();
    let db = database_with_table(temp.path()).await;
    let repo = db.get_db("app").unwrap().get_repo("main").unwrap();
    let written = repo.get_table("items").await.unwrap();
    let (mut tx, snapshot) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
    written
        .insert_tx(&InnerValue::Str("journalled".into()), Some(&mut tx))
        .await
        .unwrap();
    repo.commit_tx(tx).await.unwrap();
    drop(snapshot);
    drop(written);
    assert!(db.drop_table("app", "main", "items").await.unwrap());

    for n in 0..100 {
        let name = format!("short_{n}");
        db.add_table("app", "main", &name, false).await.unwrap();
        assert!(db.drop_table("app", "main", &name).await.unwrap());
    }

    let listed = listed_drops(&db).await;
    assert!(listed.len() < 40, "{}", listed.len());
    assert!(listed.iter().any(|name| name == "items"), "{listed:?}");
}
