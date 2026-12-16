//! End-to-end row counter coverage through the batch resolver boundary.

use shamir_query_builder::batch::Batch;
use shamir_query_builder::dict::{DictError, FieldResolver};
use shamir_query_builder::query::Query;
use shamir_query_builder::select;
use shamir_query_builder::write;
use shamir_query_builder::write::doc;
use shamir_query_types::read::{FieldId, OpSlot};
use shamir_types::access::Actor;

use super::super::common::setup_metrics_resolver;
use crate::query::batch::execute_batch_unchecked as execute_batch;

/// Deterministic test dictionary: every spelling maps to a stable nonzero
/// `FieldId` (FNV-1a), mirroring a repo-published dump without network I/O.
#[derive(Debug, Clone, Copy, Default)]
struct TestDict;

fn fid(name: &str) -> FieldId {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in name.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    FieldId::new(hash).expect("FNV-1a hash must be nonzero")
}

impl FieldResolver for TestDict {
    fn field(&self, name: &str) -> Result<FieldId, DictError> {
        Ok(fid(name))
    }
}

fn scope() -> std::rc::Rc<dyn FieldResolver> {
    std::rc::Rc::new(TestDict)
}

/// A fresh query bound to the test dictionary scope.
fn q(table: &str) -> Query {
    Query::from(table).with_scope(scope())
}

#[tokio::test]
async fn rows_viewed_and_returned_follow_actual_read_work() {
    let resolver = setup_metrics_resolver().await;

    let mut seed = Batch::new();
    seed.id(1);
    seed.try_insert(
        "insert",
        write::insert("users")
            .row(doc().set("active", true).unwrap().set("age", 10).unwrap())
            .row(doc().set("active", true).unwrap().set("age", 20).unwrap())
            .row(doc().set("active", false).unwrap().set("age", 30).unwrap()),
        &TestDict,
    )
    .unwrap();
    execute_batch(&seed.build(), &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    let mut reads = Batch::new();
    reads.id(2);
    reads
        .try_query("page", q("users").count_total(true).limit(1))
        .unwrap();
    reads
        .try_query(
            "count",
            q("users").select([select::count_all("n")]),
        )
        .unwrap();
    let response = execute_batch(&reads.build(), &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    assert_eq!(response.results[&OpSlot(0)].records.len(), 1);
    assert_eq!(response.results[&OpSlot(1)].records.len(), 1);
    let snapshot = resolver.metrics.snapshot();
    // The count_total scan streams all three stored rows despite its one-row
    // page; the count(*) shortcut consults metadata and examines no table rows.
    // (A filter pushed down into the store's stream would hide rejected rows
    // from the engine, so this read carries no filter.)
    assert_eq!(snapshot.rows_viewed, 3);
    assert_eq!(snapshot.rows_returned, 2);
}
