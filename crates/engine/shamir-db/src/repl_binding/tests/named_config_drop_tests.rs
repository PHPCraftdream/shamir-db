//! A publication or replication profile holds a database or repository by name,
//! so DROP and RENAME are refused until it no longer does.

use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl::{
    drop_publication, drop_replication_profile, publication, repl_scope, replication_profile,
};
use shamir_query_types::admin::{ReplDirection, ReplMode};

use crate::access::Actor;
use crate::engine::repo::repo_types::BoxRepoFactory;
use crate::engine::repo::RepoConfig;
use crate::{DbError, ShamirDb};

fn assert_refused<T: std::fmt::Debug>(result: Result<T, DbError>, holder: &str) {
    let error = result.expect_err("the name is still held");
    assert!(
        matches!(&error, DbError::ReplicationDestinationBound { detail } if detail.contains(holder)),
        "{error}"
    );
}

/// A database with no repositories yet: a publication naming one of them
/// passes the ephemeral-backend check.
async fn setup() -> ShamirDb {
    let db = ShamirDb::init_memory().await.expect("init");
    db.create_db("pubdb").await.expect("create db");
    db
}

async fn add_main(db: &ShamirDb) {
    db.add_repo(
        "pubdb",
        RepoConfig::new("main", BoxRepoFactory::in_memory()),
    )
    .await
    .expect("add repo");
}

async fn run(db: &ShamirDb, batch: Batch) {
    db.execute("pubdb", &batch.try_build().expect("batch request encoding"))
        .await
        .expect("execute");
}

#[tokio::test]
async fn a_publication_keeps_its_database_and_repository() {
    let db = setup().await;
    let mut batch = Batch::new();
    batch.op(
        "pub",
        publication("pub").scope(repl_scope("pubdb").repo("main").build()),
    );
    run(&db, batch).await;
    add_main(&db).await;

    let held = "publication 'pub'";
    assert_refused(db.remove_repo("pubdb", "main").await, held);
    assert_refused(db.remove_db("pubdb").await, held);
    assert_refused(
        db.rename_repo_as("pubdb", "main", "moved", Actor::System)
            .await,
        held,
    );

    let mut batch = Batch::new();
    batch
        .try_op("drop", drop_publication("pub").hmac("x"))
        .expect("builds");
    run(&db, batch).await;
    assert!(db.remove_repo("pubdb", "main").await.expect("released"));
}

#[tokio::test]
async fn a_replication_profile_keeps_its_database_and_repository() {
    let db = setup().await;
    add_main(&db).await;
    let mut batch = Batch::new();
    batch.op(
        "profile",
        replication_profile("prof").stream(
            repl_scope("pubdb").repo("main").build(),
            ReplDirection::Pull,
            ReplMode::ReadOnly,
        ),
    );
    run(&db, batch).await;

    let held = "replication profile 'prof'";
    assert_refused(db.remove_repo("pubdb", "main").await, held);
    assert_refused(db.rename_db_as("pubdb", "other", Actor::System).await, held);

    let mut batch = Batch::new();
    batch
        .try_op("drop", drop_replication_profile("prof").hmac("x"))
        .expect("builds");
    run(&db, batch).await;
    assert!(db.remove_db("pubdb").await.expect("released"));
}
