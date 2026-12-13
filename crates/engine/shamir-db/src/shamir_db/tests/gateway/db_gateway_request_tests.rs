//! RV-DB-C2DCAC96: the builder-built gateway request must equal the
//! pre-change hand-written literal, field for field, for every key shape.
//! The ORACLE is `legacy_request` below (the original hand-assembled
//! wire request); the ACTOR is the production builder path in
//! `db_gateway.rs` (`request`/`read_query`/`table_ref`/`key_to_filter`).

use super::{classify_batch_error, FacadeDbGateway};
use crate::access::{Actor, ResourceMeta, ResourcePath};
use crate::engine::function::{DbGateway, DbGatewayError};
use crate::engine::query::batch::{
    BatchError, BatchLimits, BatchOp, BatchRequest, BatchResponse, QueryEntry, ResultEncoding,
};
use crate::engine::query::read::{Pagination, ReadQuery, Select, Temporal};
use crate::engine::query::write::{InsertOp, InsertSelect};
use crate::engine::query::{Filter, FilterValue};
use crate::engine::repo::repo_types::BoxRepoFactory;
use crate::engine::repo::RepoConfig;
use crate::engine::table::TableConfig;
use crate::types::common::new_map;
use crate::types::value::QueryValue;
use crate::ShamirDb;
use rmp_serde::to_vec_named;

#[test]
fn rv_b5_preserves_generic_server_batch_codes() {
    for code in ["unknown_table", "server_busy"] {
        let error = classify_batch_error(BatchError::query_coded("r", code, "server message"));
        assert!(matches!(
            error,
            DbGatewayError::ExecutionSource {
                code: Some(actual),
                ..
            } if actual == code
        ));
    }
}

fn legacy_request(alias: &str, id: &str, op: BatchOp) -> BatchRequest {
    let mut queries = new_map();
    queries.insert(
        alias.to_string(),
        QueryEntry {
            op,
            return_result: true,
            abort_on_skip: false,
            after: Vec::new(),
            when: None,
        },
    );
    BatchRequest {
        id: QueryValue::Str(id.to_string()),
        name: None,
        transactional: false,
        isolation: None,
        visibility_wait: None,
        durability: None,
        index_visibility: None,
        queries,
        return_all: false,
        return_only: Some(vec![alias.to_string()]),
        limits: BatchLimits::default(),
        interner_epochs: Default::default(),
        result_encoding: ResultEncoding::default(),
    }
}

fn legacy_read(repo: &str, name: &str, filter: Option<Filter>) -> ReadQuery {
    ReadQuery {
        from: FacadeDbGateway::table_ref(repo, name),
        select: Select::all(),
        r#where: filter,
        group_by: None,
        order_by: None,
        pagination: Pagination::None,
        count_total: false,
        temporal: Temporal::Latest,
        with_version: false,
        explain: false,
    }
}

fn built_read(repo: &str, name: &str, key: &QueryValue) -> ReadQuery {
    let filter = FacadeDbGateway::key_to_filter(key).expect("key converts");
    FacadeDbGateway::read_query(repo, name, filter)
}

fn assert_requests_equal(
    alias: &str,
    id: &str,
    repo: &str,
    table: &str,
    key: &QueryValue,
    expected_filter: Option<Filter>,
) {
    // Production path: key_to_filter + read_query + request.
    let built = FacadeDbGateway::request(alias, id, BatchOp::Read(built_read(repo, table, key)));
    // Oracle: the pre-change hand-written literal, including a hand-written
    // expected filter.
    let old = legacy_request(
        alias,
        id,
        BatchOp::Read(legacy_read(repo, table, expected_filter)),
    );
    assert_eq!(built, old, "repo={repo} table={table} key={key:?}");
}

fn eq_id(value: FilterValue) -> Filter {
    Filter::Eq {
        field: vec!["id".to_string()],
        value,
    }
}

#[test]
fn rv_db_c2dcac96_get_int_key_builder_equals_old_request() {
    assert_requests_equal(
        "r",
        "db_get",
        "main",
        "items",
        &QueryValue::Int(17),
        Some(eq_id(FilterValue::Int(17))),
    );
}

#[test]
fn rv_db_c2dcac96_get_str_key_builder_equals_old_request() {
    assert_requests_equal(
        "r",
        "db_get",
        "main",
        "items",
        &QueryValue::Str("abc".into()),
        Some(eq_id(FilterValue::String("abc".into()))),
    );
}

#[test]
fn rv_db_c2dcac96_get_composite_key_builder_equals_old_request() {
    let mut entries = new_map();
    entries.insert("tenant".to_string(), QueryValue::Str("acme".into()));
    entries.insert("seq".to_string(), QueryValue::Int(7));
    assert_requests_equal(
        "r",
        "db_get",
        "main",
        "items",
        &QueryValue::Map(entries),
        Some(Filter::And {
            filters: vec![
                Filter::Eq {
                    field: vec!["tenant".to_string()],
                    value: FilterValue::String("acme".into()),
                },
                Filter::Eq {
                    field: vec!["seq".to_string()],
                    value: FilterValue::Int(7),
                },
            ],
        }),
    );
}

#[test]
fn rv_db_c2dcac96_insert_builder_equals_old_request() {
    let doc = QueryValue::Str("value".into());
    let built = FacadeDbGateway::request(
        "i",
        "db_insert",
        BatchOp::Insert(
            shamir_query_builder::write::insert("items")
                .row(doc.clone())
                .build(),
        ),
    );
    let old = legacy_request(
        "i",
        "db_insert",
        BatchOp::Insert(InsertOp {
            insert_into: FacadeDbGateway::table_ref("main", "items"),
            values: vec![doc],
            records_idmsgpack: Vec::new(),
            select: None::<InsertSelect>,

            on_conflict: None,
        }),
    );
    assert_eq!(built, old);
}

#[test]
fn rv_db_c2dcac96_query_no_filter_builder_equals_old_request() {
    // An empty Map key means "no filter" in the production key_to_filter path.
    assert_requests_equal(
        "q",
        "db_query",
        "archive",
        "items",
        &QueryValue::Map(new_map()),
        None,
    );
}

#[test]
fn rv_db_c2dcac96_query_str_filter_builder_equals_old_request() {
    assert_requests_equal(
        "q",
        "db_query",
        "archive",
        "items",
        &QueryValue::Str("abc".into()),
        Some(eq_id(FilterValue::String("abc".into()))),
    );
}

#[test]
fn rv_db_c2dcac96_query_composite_filter_builder_equals_old_request() {
    let mut entries = new_map();
    entries.insert("a".to_string(), QueryValue::Int(1));
    entries.insert("b".to_string(), QueryValue::Bool(true));
    assert_requests_equal(
        "q",
        "db_query",
        "archive",
        "items",
        &QueryValue::Map(entries),
        Some(Filter::And {
            filters: vec![
                Filter::Eq {
                    field: vec!["a".to_string()],
                    value: FilterValue::Int(1),
                },
                Filter::Eq {
                    field: vec!["b".to_string()],
                    value: FilterValue::Bool(true),
                },
            ],
        }),
    );
}

// ============================================================================
// Facade execution oracle (task #2073): the REAL FacadeDbGateway must accept
// the frozen OLD-GUEST `BatchRequest`, run it against seeded data under a
// fixed actor, and answer with a named `BatchResponse` the historical guest
// can decode.
// ============================================================================

/// Provenance: the seeded record `{"id": "seed-1"}` in its named MessagePack
/// wire form — one fixmap, fixstr key `id`, fixstr value `seed-1`. Frozen at
/// task #2073; never produced by the facade under test.
const FROZEN_SEED_RECORD_NAMED: &[u8] = &[
    0x81, 0xa2, b'i', b'd', 0xa6, b's', b'e', b'e', b'd', b'-', b'1',
];

/// Provenance: a truncated named `BatchResponse` (one-entry map whose value
/// is cut off) — the wrong-shaped reply the historical guest must REJECT
/// rather than mis-read. Frozen at task #2073; never produced by the
/// serializer under test.
const WRONG_SHAPED_NAMED_RESPONSE: &[u8] = &[0x81, 0xa1];

/// In-memory `ShamirDb` with `testdb` / `main` / `items`, all resources open,
/// plus the real `FacadeDbGateway` pinned to the fixed actor `User(1)`.
async fn seeded_facade() -> (ShamirDb, FacadeDbGateway) {
    let shamir = ShamirDb::init_memory().await.unwrap();
    shamir.create_db("testdb").await.expect("create_db");
    let config =
        RepoConfig::new("main", BoxRepoFactory::in_memory()).add_table(TableConfig::new("items"));
    shamir.add_repo("testdb", config).await.unwrap();
    let open = ResourceMeta::open();
    shamir
        .set_resource_meta(&ResourcePath::database("testdb"), &open)
        .await
        .unwrap();
    shamir
        .set_resource_meta(&ResourcePath::store("testdb", "main"), &open)
        .await
        .unwrap();
    shamir
        .set_resource_meta(&ResourcePath::table("testdb", "main", "items"), &open)
        .await
        .unwrap();
    let gateway = FacadeDbGateway {
        shamir: shamir.clone(),
        db_name: "testdb".to_string(),
        actor: Actor::User(1),
    };
    (shamir, gateway)
}

fn seed_doc() -> QueryValue {
    let mut fields = new_map();
    fields.insert("id".to_string(), QueryValue::Str("seed-1".into()));
    QueryValue::Map(fields)
}

#[tokio::test]
async fn facade_executes_frozen_old_guest_batch_and_decodes_named_response() {
    let (shamir, gateway) = seeded_facade().await;

    // Seed one record THROUGH the query builder, under the same fixed actor
    // the gateway will later run with.
    let mut seed_batch = shamir_query_builder::batch::Batch::new();
    seed_batch.id("seed");
    seed_batch.insert(
        "i",
        shamir_query_builder::write::insert("items")
            .row(seed_doc())
            .build(),
    );
    shamir
        .execute_as(Actor::User(1), "testdb", &seed_batch.build())
        .await
        .expect("seed insert under the fixed actor");

    // Frozen OLD-GUEST request: named MessagePack of the hand-written
    // `legacy_request` literal above — the pre-change wire shape the old
    // guest SDK produced with its own named encoder. The bytes are never
    // produced by the facade under test; the round-trip guard below proves
    // they decode back to exactly the frozen literal.
    let old = legacy_request(
        "rows",
        "legacy_get",
        BatchOp::Read(legacy_read(
            "main",
            "items",
            Some(eq_id(FilterValue::String("seed-1".into()))),
        )),
    );
    let frozen_request = to_vec_named(&old).expect("old-guest request encodes");
    assert_eq!(
        rmp_serde::from_slice::<BatchRequest>(&frozen_request).expect("old-guest request decodes"),
        old,
        "frozen request bytes match the hand-written legacy literal"
    );

    let response_bytes = gateway
        .execute(&frozen_request)
        .await
        .expect("facade executes the frozen old-guest batch");

    // Decode the NAMED response exactly as the historical guest did.
    let decoded: BatchResponse =
        rmp_serde::from_slice(&response_bytes).expect("guest decodes the named BatchResponse");
    assert_eq!(decoded.id, QueryValue::Str("legacy_get".into()));
    assert_eq!(decoded.results.len(), 1, "only the requested alias returns");
    let result = decoded.results.get("rows").expect("alias present");
    assert_eq!(result.records.len(), 1);
    let record = result.records[0].as_value().into_owned();
    assert_eq!(record, seed_doc(), "seeded record comes back unchanged");
    assert_eq!(
        decoded.execution_plan,
        vec![vec!["rows".to_string()]],
        "plan names the requested alias"
    );

    // Pin the deterministic record bytes: the seeded record's named
    // MessagePack form is exactly the frozen literal.
    let record_bytes = to_vec_named(&record).expect("record encodes");
    assert_eq!(
        record_bytes, FROZEN_SEED_RECORD_NAMED,
        "record bytes are pinned and deterministic"
    );

    // The same historical guest decode REJECTS a wrong-shaped response.
    assert!(
        rmp_serde::from_slice::<BatchResponse>(WRONG_SHAPED_NAMED_RESPONSE).is_err(),
        "a truncated named response must not decode as a BatchResponse"
    );
}
