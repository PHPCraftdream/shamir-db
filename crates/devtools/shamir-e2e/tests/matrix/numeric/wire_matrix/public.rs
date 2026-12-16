use futures::StreamExt;
use shamir_client::builder::batch::Batch;
use shamir_client::builder::doc;
use shamir_client::builder::val::lit_u64;
use shamir_client::builder::write::{delete, insert, update};
use shamir_client::builder::Query;
use shamir_client::{BodyCodec, Client};
use shamir_test_diag::FlakeGuard;
use shamir_types::types::value::QueryValue;

use crate::common::{boot, create_db_and_items, options};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn wire_matrix_public_client_crud_and_typed_values() {
    let guard = FlakeGuard::new("A5 public Rust client wire matrix");
    let matrix = boot().await;
    guard.mark("stock server booted");
    let client = Client::connect_plain_with_body_codec(
        options(matrix.plain).with_body_codec(BodyCodec::Numeric),
    )
    .await
    .expect("public numeric client connects to stock server");
    client.ping().await.expect("typed Pong");
    guard.mark("typed ping passed");

    let db = "a5_wire_matrix";
    create_db_and_items(&client, db).await;
    let mut insert_row = Batch::new();
    insert_row.id("a5-insert");
    insert_row.insert(
        "put",
        insert("items").row(
            doc! {
                "sku" => "a5-row",
                "marker" => "seeded",
                "payload" => QueryValue::Bin(vec![0x00, 0x7f, 0xff]),
            }
            .set_value("wide", QueryValue::Big(u64::MAX.into())),
        ),
    );
    client
        .execute(db, insert_row.build())
        .await
        .expect("builder insert succeeds");

    let query = Query::from("items")
        .where_(shamir_client::builder::filter::eq("marker", "seeded"))
        .select(["sku", "marker", "wide", "payload"])
        .build();
    let mut read = Batch::new();
    read.id("a5-filtered-read");
    read.query("selected", query);
    let response = client
        .execute(db, read.build())
        .await
        .expect("filtered projected read succeeds");
    let records = &response.results["selected"].records;
    assert_eq!(records.len(), 1, "filter selects the seeded row");
    let row = &records[0];
    assert_eq!(row.get_value_str("sku"), Some("a5-row"));
    assert_eq!(row.get_value_str("marker"), Some("seeded"));
    assert_eq!(
        row.get_value("wide"),
        Some(&QueryValue::Str(u64::MAX.to_string())),
        "Big values use their documented decimal-string wire representation"
    );
    assert!(matches!(
        row.get_value("payload"),
        Some(shamir_types::types::value::QueryValue::Bin(bytes))
            if bytes == &[0x00, 0x7f, 0xff]
    ));
    let big_query = Query::from("items")
        .where_(shamir_client::builder::filter::eq(
            "wide",
            lit_u64(u64::MAX),
        ))
        .build();
    let mut big_read = Batch::new();
    big_read.id("a5-big-filter");
    big_read.query("exact", big_query);
    let exact = client
        .execute(db, big_read.build())
        .await
        .expect("u64 max filter");
    assert_eq!(exact.results["exact"].records.len(), 1);

    let mut cursor = client.stream_cursor(db, Query::from("items").build(), 1);
    let cursor_row = cursor
        .next()
        .await
        .expect("cursor yields first page")
        .expect("cursor row");
    assert_eq!(cursor_row.get_value_str("sku"), Some("a5-row"));
    cursor.close().await.expect("cursor close reaches server");

    let mut update_row = Batch::new();
    update_row.id("a5-update");
    update_row.update(
        "change",
        update("items")
            .where_(shamir_client::builder::filter::eq("sku", "a5-row"))
            .set(doc! { "marker" => "updated" })
            .build()
            .expect("update builder"),
    );
    client
        .execute(db, update_row.build())
        .await
        .expect("update succeeds");
    let mut verify_update = Batch::new();
    verify_update.id("a5-verify-update");
    verify_update.query(
        "updated",
        Query::from("items")
            .where_(shamir_client::builder::filter::eq("sku", "a5-row"))
            .build(),
    );
    let response = client
        .execute(db, verify_update.build())
        .await
        .expect("updated read");
    assert_eq!(
        response.results["updated"].records[0].get_value_str("marker"),
        Some("updated")
    );

    let mut delete_row = Batch::new();
    delete_row.id("a5-delete");
    delete_row.delete(
        "remove",
        delete("items")
            .where_(shamir_client::builder::filter::eq("sku", "a5-row"))
            .build()
            .expect("delete builder"),
    );
    client
        .execute(db, delete_row.build())
        .await
        .expect("delete succeeds");
    let mut verify_delete = Batch::new();
    verify_delete.id("a5-verify-delete");
    verify_delete.query("remaining", Query::from("items"));
    let response = client
        .execute(db, verify_delete.build())
        .await
        .expect("post-delete read");
    assert!(response.results["remaining"].records.is_empty());

    let mut list = Batch::new();
    list.id("a5-admin-call");
    list.list_databases("databases", shamir_client::builder::ddl::list_databases());
    let admin_response = client
        .execute(db, list.build())
        .await
        .expect("admin catalogue request");
    assert!(!admin_response.results["databases"].records.is_empty());

    let mut receipt_batch = Batch::new();
    receipt_batch.id("a5-receipt-write");
    receipt_batch.insert(
        "receipt-put",
        insert("items").row(doc! { "sku" => "a5-receipt-row", "marker" => "receipt" }),
    );
    let (_, receipts) = client
        .execute_with_receipts(db, receipt_batch.build(), None)
        .await
        .expect("write receipt extraction");
    assert_eq!(receipts.len(), 1, "one typed write receipt is returned");

    let error = client
        .execute("a5_missing_database", Batch::new().build())
        .await
        .expect_err("missing database refused");
    assert!(
        matches!(error, shamir_client::ClientError::Db { .. }),
        "typed refusal: {error:?}"
    );

    let mut transactional = Batch::new();
    transactional.id("a5-transactional-insert");
    transactional.insert(
        "tx-put",
        insert("items").row(doc! { "sku" => "a5-tx-row", "marker" => "transactional" }),
    );
    let (_, receipt) = client
        .execute_transactional(db, transactional.build(), None)
        .await
        .expect("transactional batch commits with a typed receipt");
    assert!(matches!(
        receipt,
        shamir_client::CommitResult::Committed { .. }
    ));

    let mut verify_tx = Batch::new();
    verify_tx.id("a5-verify-transactional");
    verify_tx.query(
        "committed",
        Query::from("items")
            .where_(shamir_client::builder::filter::eq("sku", "a5-tx-row"))
            .build(),
    );
    let response = client
        .execute(db, verify_tx.build())
        .await
        .expect("read committed row");
    assert_eq!(response.results["committed"].records.len(), 1);

    let mut batch = Batch::new();
    batch.id("a5-rollback-insert");
    batch.transactional();
    batch.insert(
        "rolled-back",
        insert("items").row(doc! { "sku" => "a5-rollback-row", "marker" => "rollback" }),
    );
    let skipped = batch.query(
        "abort-trigger",
        Query::from("items")
            .where_(shamir_client::builder::filter::eq("sku", "a5-no-such-row"))
            .build(),
    );
    batch.when(
        &skipped,
        shamir_client::builder::filter::is_not_null("never_present"),
    );
    batch.abort_on_skip(&skipped);
    let response = client
        .execute(db, batch.build())
        .await
        .expect("rollback result is typed");
    let tx = response
        .transaction
        .as_ref()
        .expect("transaction outcome is returned");
    assert_eq!(tx.status, "aborted", "abort-on-skip aborts transaction");
    assert_eq!(tx.abort_code.as_deref(), Some("skip_aborted"));
    let after_rollback = client
        .execute(db, {
            let mut query = Batch::new();
            query.id("a5-rollback-check");
            query.query(
                "absent",
                Query::from("items")
                    .where_(shamir_client::builder::filter::eq("sku", "a5-rollback-row"))
                    .build(),
            );
            query.build()
        })
        .await
        .expect("rollback verification read");
    assert_eq!(
        after_rollback.results["absent"].records.len(),
        0,
        "rolled-back insert is not visible"
    );

    let mut cursor = client.stream_cursor(
        db,
        Query::from("items")
            .where_(shamir_client::builder::filter::eq("sku", "a5-no-such-row"))
            .build(),
        1,
    );
    assert!(cursor.next().await.is_none(), "empty cursor yields no rows");
    cursor.close().await.expect("cursor close");
    guard.mark("update/delete/transactions/refusal/cursor typed results passed");

    client.close().await;
    matrix.shutdown().await;
}
