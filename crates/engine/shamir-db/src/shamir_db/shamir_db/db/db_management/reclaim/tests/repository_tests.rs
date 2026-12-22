use std::time::Duration;

use shamir_storage::storage_fjall::FjallRepo;
use tokio::runtime::Builder;
use tokio::time::Instant;

use crate::engine::repo::{BoxRepoFactory, RepoConfig};
use crate::engine::table::TableConfig;
use crate::shamir_db::ShamirDb;
use crate::DbError;

use super::support::{
    catalogued_dir, create_repo, drop_repo, eventually, journal_of, open, write_row,
};

#[tokio::test]
async fn drop_repo_removes_its_directory_and_journal() {
    let temp = tempfile::tempdir().unwrap();
    let db = open(temp.path()).await;
    db.create_db("app").await.unwrap();
    create_repo(&db, &["items"]).await;
    write_row(&db, "main", "items").await;
    let dir = temp.path().join("app").join("main");
    assert!(dir.is_dir());

    drop_repo(&db).await;

    let journal = journal_of(&dir);
    eventually("the dropped repository leaves the disk", || {
        !dir.exists() && !journal.exists()
    })
    .await;
}

#[tokio::test]
async fn a_repository_created_again_never_opens_the_old_directory() {
    let temp = tempfile::tempdir().unwrap();
    let db = open(temp.path()).await;
    db.create_db("app").await.unwrap();
    create_repo(&db, &["items"]).await;
    write_row(&db, "main", "items").await;
    let old = temp.path().join("app").join("main");
    let reader = db.get_db("app").unwrap().get_repo("main").unwrap();

    drop_repo(&db).await;
    assert!(old.is_dir(), "nothing is removed under a reader");
    create_repo(&db, &[]).await;

    let new = catalogued_dir(&db, "main").await;
    assert_ne!(new, old);
    assert!(!db.get_db("app").unwrap().has_table("main", "items"));
    drop(reader);
    eventually("the old directory goes with its last reader", || {
        !old.exists()
    })
    .await;
    assert!(new.is_dir(), "the new repository keeps its own");
}

#[test]
fn an_unfinished_removal_completes_at_the_next_start() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("app").join("main");
    let runtime = Builder::new_current_thread().enable_all().build().unwrap();
    let reader = runtime.block_on(async {
        let db = open(temp.path()).await;
        db.create_db("app").await.unwrap();
        create_repo(&db, &["items"]).await;
        write_row(&db, "main", "items").await;
        let reader = db.get_db("app").unwrap().get_repo("main").unwrap();
        drop_repo(&db).await;
        reader
    });
    // The server dies before the removal: nothing runs after `block_on`.
    assert!(dir.is_dir());
    {
        let _context = runtime.enter();
        drop(reader);
    }
    drop(runtime);

    let runtime = Builder::new_current_thread().enable_all().build().unwrap();
    runtime.block_on(async {
        let db = open(temp.path()).await;
        eventually("the start finishes the removal", || !dir.exists()).await;
        assert!(!db.get_db("app").unwrap().has_repo("main"));
    });
}

#[tokio::test]
async fn drop_removes_every_repository_and_catalogue_row() {
    let temp = tempfile::tempdir().unwrap();
    let db = open(temp.path()).await;
    db.create_db("app").await.unwrap();
    create_repo(&db, &["items"]).await;
    for name in ["extra", "other"] {
        let factory = BoxRepoFactory::fjall_raw(temp.path().join(name));
        let config = RepoConfig::new(name, factory).add_table(TableConfig::new("t"));
        db.add_repo("app", config).await.unwrap();
        write_row(&db, name, "t").await;
    }

    assert!(db.remove_repo("app", "other").await.unwrap());
    let rows = db.system_store().load_tables().await.unwrap();
    assert!(rows
        .iter()
        .all(|row| row["repo_name"].as_str() != Some("other")));

    assert!(db.remove_db("app").await.unwrap());
    assert!(db
        .system_store()
        .load_repositories()
        .await
        .unwrap()
        .is_empty());
    assert!(db.system_store().load_tables().await.unwrap().is_empty());
    let dirs = [
        temp.path().join("app").join("main"),
        temp.path().join("extra"),
        temp.path().join("other"),
    ];
    eventually("every repository leaves the disk", || {
        dirs.iter().all(|dir| !dir.exists())
    })
    .await;

    drop(db);
    let db = open(temp.path()).await;
    assert!(!db.has_db("app"));
}

#[tokio::test]
async fn a_failed_creation_leaves_no_directory() {
    let temp = tempfile::tempdir().unwrap();
    let db = open(temp.path()).await;
    db.create_db("app").await.unwrap();
    let dir = temp.path().join("app").join("main");
    db.system_store().arm_catalogue_write_fault(1);

    let config = RepoConfig::new("main", BoxRepoFactory::fjall_raw(&dir));
    assert!(db.add_repo("app", config).await.is_err());

    eventually("the failed creation is removed", || !dir.exists()).await;
}

#[tokio::test]
async fn a_cancelled_creation_leaves_no_directory() {
    let temp = tempfile::tempdir().unwrap();
    let db = open(temp.path()).await;
    db.create_db("app").await.unwrap();
    let dir = temp.path().join("app").join("main");

    let config = RepoConfig::new("main", BoxRepoFactory::fjall_raw(&dir));
    let mut creation = Box::pin(db.add_repo("app", config));
    while !dir.exists() {
        assert!(futures::poll!(creation.as_mut()).is_pending());
        tokio::task::yield_now().await;
    }
    drop(creation);

    eventually("the cancelled creation is removed", || !dir.exists()).await;
    assert!(!db.get_db("app").unwrap().has_repo("main"));
}

#[tokio::test]
async fn a_new_repository_never_opens_a_directory_left_behind() {
    let temp = tempfile::tempdir().unwrap();
    let old = temp.path().join("app").join("main");
    drop(FjallRepo::new(&old).unwrap());
    let db = open(temp.path()).await;
    assert_eq!(
        db.orphaned_repository_directories().await.unwrap(),
        vec![old.clone()]
    );
    db.create_db("app").await.unwrap();

    assert_eq!(
        db.unused_repository_dir(&old).await.unwrap(),
        temp.path().join("app").join("main~2")
    );
    let config = RepoConfig::new("main", BoxRepoFactory::fjall_raw(&old));
    let error = db.add_repo("app", config).await.unwrap_err();
    assert!(matches!(error, DbError::Conflict(_)), "got {error:?}");
    create_repo(&db, &[]).await;

    assert_ne!(catalogued_dir(&db, "main").await, old);
    assert!(old.is_dir(), "a leftover is never removed silently");
}

#[tokio::test]
async fn a_backup_hold_keeps_dropped_data() {
    let temp = tempfile::tempdir().unwrap();
    let db = open(temp.path()).await;
    db.create_db("app").await.unwrap();
    create_repo(&db, &["items"]).await;
    let dir = temp.path().join("app").join("main");
    let hold = db.hold_dropped_data().await;

    drop_repo(&db).await;
    // Longer than several removal retries.
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(dir.is_dir());
    drop(hold);

    eventually("the removal runs after the backup", || !dir.exists()).await;
}

/// The order is: unregister, the repository row, the table rows. A drop cut
/// short between the last two is finished by the next start.
#[tokio::test]
async fn a_drop_cut_short_after_the_repository_row_finishes_at_the_next_start() {
    let temp = tempfile::tempdir().unwrap();
    let db = open(temp.path()).await;
    db.create_db("app").await.unwrap();
    let factory = BoxRepoFactory::fjall_raw(temp.path().join("app").join("main"));
    let config = RepoConfig::new("main", factory).add_table(TableConfig::new("items"));
    db.add_repo("app", config).await.unwrap();
    // The repository row is the first catalogue write of the drop.
    db.system_store().arm_catalogue_write_fault(2);

    assert!(db.remove_repo("app", "main").await.is_err());
    drop(db);
    let db = open(temp.path()).await;

    assert!(!db.get_db("app").unwrap().has_repo("main"));
    assert!(db.system_store().load_tables().await.unwrap().is_empty());
}

#[tokio::test]
async fn shutdown_stops_removals_and_the_next_start_finishes_them() {
    let temp = tempfile::tempdir().unwrap();
    let db = open(temp.path()).await;
    db.create_db("app").await.unwrap();
    create_repo(&db, &["items"]).await;
    let dir = temp.path().join("app").join("main");

    let running = db.reclaimer.working().await;
    assert!(
        !db.stop_removals(Instant::now() + Duration::from_millis(100))
            .await
    );
    drop(running);
    assert!(
        db.stop_removals(Instant::now() + Duration::from_secs(60))
            .await
    );

    drop_repo(&db).await;
    // Longer than several removal retries.
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(dir.is_dir(), "no removal starts after the stop");
    drop(db);
    let _db = open(temp.path()).await;
    eventually("the next start removes it", || !dir.exists()).await;
}

async fn dropped_records(db: &ShamirDb) -> usize {
    let value = db.system_store().load_setting("dropped_tables").await;
    let value = value.unwrap().expect("the list is saved");
    value.as_array().expect("a list").len()
}

/// Records of a repository outside the data directory: its directory is never
/// removed, so the drop itself clears them.
#[tokio::test]
async fn dropping_a_repository_forgets_its_dropped_table_records() {
    let temp = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let db = open(temp.path()).await;
    db.create_db("app").await.unwrap();
    let factory = BoxRepoFactory::fjall_raw(outside.path().join("main"));
    let config = RepoConfig::new("main", factory).add_table(TableConfig::new("items"));
    db.add_repo("app", config).await.unwrap();
    db.drop_table("app", "main", "items").await.unwrap();
    assert_eq!(dropped_records(&db).await, 1);

    db.remove_repo("app", "main").await.unwrap();

    assert_eq!(dropped_records(&db).await, 0);
}
