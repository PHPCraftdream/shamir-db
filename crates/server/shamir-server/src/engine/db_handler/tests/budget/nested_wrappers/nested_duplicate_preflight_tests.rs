//! Raw-wire duplicate nested aliases must be capped before BatchOp buffers
//! their op into QueryValue and typed decoding collapses duplicate keys.

use serde::Serialize;
use std::collections::BTreeMap;
use std::sync::Arc;

use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_connect::server::conn_services::ConnectionServices;
use shamir_connect::server::dispatch::RequestHandler;
use shamir_connect::server::session::{Session, SessionPermissions};
use shamir_db::ShamirDb;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::write;
use shamir_query_types::wire::codec::wire_encode;
use shamir_query_types::wire::{DbRequest, DbResponse, CURRENT_QUERY_LANG_VERSION};

use crate::db_handler::handler::ShamirDbHandler;

struct DuplicateMap(usize);
impl Serialize for DuplicateMap {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_map(
            (0..self.0).map(|_| ("alias", shamir_query_builder::Query::from("t").build())),
        )
    }
}

#[derive(Serialize)]
struct RawBatch {
    id: &'static str,
    queries: DuplicateMap,
}

#[derive(Serialize)]
struct RawSubBatch {
    batch: RawBatch,
}

#[derive(Serialize)]
struct RawQueryEntry {
    op: BTreeMap<u64, RawSubBatch>,
    return_result: bool,
}

#[derive(Serialize)]
struct RawOuterBatch {
    id: &'static str,
    queries: BTreeMap<&'static str, RawQueryEntry>,
}

#[derive(Serialize)]
struct RawExecute {
    op: &'static str,
    query_version: u32,
    db: &'static str,
    batch: RawOuterBatch,
}

fn session() -> Session {
    Session::new(
        [0xAB; 16],
        "alice".into(),
        SessionPermissions::new(false, false, vec!["read_write".into()]),
        TransportKind::Tcp,
        BindingMode::TlsExporter,
        [0; 32],
        0,
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rv_collections_da7d2cd3_builder_insert_cap_is_validated_before_decode() {
    let mut batch = Batch::new();
    batch.id("insert-cap");
    let mut b = write::doc();
    for index in 0..1001 {
        b = b
            .set(format!("field_{index}"), index as i64)
            .expect("add document field");
    }
    let insert = write::insert("t").row(b).build();
    batch.op("insert", insert);
    let batch_request = batch
        .to_request_via_msgpack()
        .expect("batch request encoding");
    let bytes = wire_encode(&DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: "prod".into(),
        batch: batch_request,
    })
    .expect("serialize numeric execute request");

    assert!(
        shamir_query_types::wire::preflight::numeric_caps::validate_numeric_request_caps(&bytes)
            .is_ok()
    );
    let decoded = shamir_query_types::wire::codec::wire_decode::<DbRequest>(&bytes)
        .expect("strict typed decode");
    assert!(matches!(decoded, DbRequest::Execute { .. }));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rv_collections_da7d2cd3_handler_preflights_nested_duplicate_map_before_decode() {
    let db = ShamirDb::init_memory().await.expect("init shamir");
    let handler = ShamirDbHandler::new(Arc::new(db));
    let complete = wire_encode(&RawExecute {
        op: "execute",
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: "prod",
        batch: RawOuterBatch {
            id: "outer",
            queries: [(
                "sub",
                RawQueryEntry {
                    op: [(
                        66,
                        RawSubBatch {
                            batch: RawBatch {
                                id: "nested",
                                queries: DuplicateMap(1001),
                            },
                        },
                    )]
                    .into_iter()
                    .collect(),
                    return_result: true,
                },
            )]
            .into_iter()
            .collect(),
        },
    })
    .expect("encode numeric raw duplicate fixture");
    let response = handler
        .handle(&session(), &complete, &ConnectionServices::without_push(0))
        .await
        .expect("invalid request returns encoded error");
    let response: DbResponse =
        shamir_query_types::wire::codec::wire_decode(&response).expect("decode response");
    assert!(matches!(response, DbResponse::Error { code, message }
        if code == "invalid_request" && message.contains("alias cap")));

    // The numeric raw walk runs first, so a truncated body would be refused
    // as a bad walk before the cap pass: the fixture stays complete and the
    // same body fails strict typed decode on its own (duplicate keys), which
    // proves the alias-cap refusal above came from the preflight.
    let decoded = shamir_query_types::wire::codec::wire_decode::<DbRequest>(&complete);
    assert!(
        decoded.is_err(),
        "the duplicate-key fixture fails strict typed decode without the preflight"
    );
}
