//! A request is dropped with its connection. Its rename or drop runs to the
//! end all the same.

use std::time::Duration;

use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl;
use shamir_query_types::batch::BatchOp;
use tokio::time::Instant;

use crate::shamir_db::ShamirDb;

const WAIT: Duration = Duration::from_secs(60);

/// Send `op`, drop the request while it waits for the control lock, and wait
/// until its work is over.
async fn abandon(db: &ShamirDb, serving: &'static str, op: BatchOp) {
    let control = db.lock_replication_control().await;
    let mut batch = Batch::new();
    batch.op("op", op);
    let batch = batch.try_build().expect("batch request encoding");
    let server = db.clone();
    let request = tokio::spawn(async move { server.execute(serving, &batch).await });
    // Shutdown waits for work that runs apart from its request.
    let deadline = Instant::now() + WAIT;
    while db.stop_removals(Instant::now()).await {
        assert!(Instant::now() < deadline, "the work never left the request");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    request.abort();
    assert!(request.await.is_err(), "the request was still running");
    drop(control);
    assert!(db.stop_removals(Instant::now() + WAIT).await);
}

fn tables(db: &ShamirDb, name: &str, repo: &str) -> Vec<String> {
    let mut tables = db.get_db(name).unwrap().list_tables(repo).unwrap();
    tables.sort();
    tables
}

#[tokio::test]
async fn a_rename_or_drop_outlives_its_request() {
    let db = ShamirDb::init_memory().await.unwrap();
    db.create_db("other").await.unwrap();
    db.create_db("a").await.unwrap();
    let mut batch = Batch::new();
    batch.create_repo("main", ddl::create_repo("main").tables(["t", "u"]));
    db.execute("a", &batch.try_build().expect("batch request encoding"))
        .await
        .unwrap();

    abandon(&db, "a", ddl::rename_table("t", "t2").build()).await;
    assert_eq!(tables(&db, "a", "main"), ["t2", "u"]);

    let drop_table = ddl::drop_table("u").hmac("x").build().expect("op");
    abandon(&db, "a", drop_table).await;
    assert_eq!(tables(&db, "a", "main"), ["t2"]);

    abandon(&db, "a", ddl::rename_repo("main", "moved").build()).await;
    assert_eq!(tables(&db, "a", "moved"), ["t2"]);

    abandon(&db, "other", ddl::rename_db("a", "b").build()).await;
    assert!(db.has_db("b") && !db.has_db("a"));

    let drop_repo = ddl::drop_repo("moved").hmac("x").cascade().build();
    abandon(&db, "b", drop_repo.expect("op")).await;
    assert!(db.get_db("b").unwrap().list_repos().is_empty());

    let drop_db = ddl::drop_db("b").hmac("x").build().expect("op");
    abandon(&db, "other", drop_db).await;
    assert!(!db.has_db("b"));
}
