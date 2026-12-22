//! A rename cut short is finished, or forgotten, never left in part.

use crate::access::{Actor, ResourceMeta};
use crate::types::value::QueryValue;

use super::super::PendingRename;
use super::support::{database, has_row, open};

#[tokio::test]
async fn a_database_rename_that_fails_midway_is_finished() {
    let temp = tempfile::tempdir().unwrap();
    let (db, ids) = database(temp.path()).await;
    // The new database row, the removal of the old, then the repository row.
    db.system_store().arm_catalogue_write_fault(3);

    // Completed on the spot, so reported as done.
    db.rename_db("a", "b").await.unwrap();
    assert!(db.has_db("b") && !db.has_db("a"));
    drop(db);
    let db = open(temp.path()).await;

    assert!(db.has_db("b") && !db.has_db("a"));
    assert!(has_row(&db, "b", "main", &ids).await);
    assert!(db.held_out_repositories().await.unwrap().is_empty());
}

#[tokio::test]
async fn a_repository_rename_that_fails_midway_is_finished() {
    let temp = tempfile::tempdir().unwrap();
    let (db, ids) = database(temp.path()).await;
    // The new repository row, the removal of the old, then the table row.
    db.system_store().arm_catalogue_write_fault(3);

    db.rename_repo_as("a", "main", "moved", Actor::System)
        .await
        .unwrap();
    drop(db);
    let db = open(temp.path()).await;

    assert!(has_row(&db, "a", "moved", &ids).await);
    assert!(!db.get_db("a").unwrap().has_repo("main"));
}

#[tokio::test]
async fn a_start_finishes_a_database_rename_a_crash_cut_short() {
    let temp = tempfile::tempdir().unwrap();
    let (db, ids) = database(temp.path()).await;
    let store = db.system_store();
    let mut row = store.load_database("a").await.unwrap().unwrap();
    let meta = ResourceMeta::from_record(&row);
    let rename = PendingRename::database("a", "b", &row);
    if let QueryValue::Map(fields) = &mut row {
        fields.insert("name".into(), QueryValue::Str("b".into()));
    }
    db.begin_rename(&rename).await.unwrap();
    store.save_database("b", &row, &meta).await.unwrap();
    store.remove_database("a").await.unwrap();
    drop(db);

    let db = open(temp.path()).await;

    assert!(db.has_db("b") && !db.has_db("a"));
    assert!(has_row(&db, "b", "main", &ids).await);
}

#[tokio::test]
async fn a_start_forgets_a_rename_that_had_changed_nothing() {
    let temp = tempfile::tempdir().unwrap();
    let (db, ids) = database(temp.path()).await;
    let row = db.system_store().load_database("a").await.unwrap().unwrap();
    db.begin_rename(&PendingRename::database("a", "b", &row))
        .await
        .unwrap();
    drop(db);

    let db = open(temp.path()).await;

    assert!(db.has_db("a") && !db.has_db("b"));
    assert!(has_row(&db, "a", "main", &ids).await);
}
