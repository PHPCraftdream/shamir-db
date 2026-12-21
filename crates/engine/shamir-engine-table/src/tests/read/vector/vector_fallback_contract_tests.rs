//! Filtered-vector queries with no vector index fall back to the plain scan
//! paths, which must still honour the requested row contract: numeric rows
//! under the counting path (`ResultEncoding::Id`) and name-keyed `Direct`
//! rows under the local streaming contract.

use crate::support::test_seams::test_support::filter_field_target::field_target;
use crate::TableManager;
use shamir_engine_query::query::filter::eval_context::FilterContext;
use shamir_query_types::batch::ResultEncoding;
use shamir_query_types::filter::{Filter, FilterValue};
use shamir_query_types::read::select::Select;
use shamir_query_types::read::{OutputSlot, QueryRecord, ReadQuery};
use shamir_query_types::write::DVal;
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::Store;
use shamir_types::core::interner::Interner;
use shamir_types::types::common::new_map;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;
use std::sync::Arc;

async fn make_table() -> TableManager {
    let data: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let info: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    TableManager::create("t".into(), data, info).await.unwrap()
}

async fn seed_rows(tbl: &TableManager) -> (RecordId, RecordId) {
    let interner = tbl.interner().get().await.unwrap();
    let embedding_key = interner.touch_ind("embedding").unwrap().into_key();
    let city_key = interner.touch_ind("city").unwrap().into_key();
    tbl.interner().persist().await.unwrap();
    drop(interner);

    let embedding = InnerValue::List(vec![InnerValue::F64(1.0), InnerValue::F64(0.0)]);

    let mut nyc = new_map();
    nyc.insert(embedding_key.clone(), embedding.clone());
    nyc.insert(city_key.clone(), InnerValue::Str("NYC".to_owned()));
    let nyc_id = tbl.insert(&InnerValue::Map(nyc)).await.unwrap();

    let mut la = new_map();
    la.insert(embedding_key, embedding);
    la.insert(city_key, InnerValue::Str("LA".to_owned()));
    let la_id = tbl.insert(&InnerValue::Map(la)).await.unwrap();

    (nyc_id, la_id)
}

fn vector_city_query(interner: &Interner, count_total: bool) -> ReadQuery {
    let query = ReadQuery::new("t")
        .select(Select::fields([field_target(interner, "city")]))
        .filter(Filter::And {
            filters: vec![
                Filter::VectorSimilarity {
                    field: field_target(interner, "embedding"),
                    query: vec![1.0, 0.0],
                    k: 5,
                    ef_search: None,
                    oversample: None,
                },
                Filter::Eq {
                    field: field_target(interner, "city"),
                    value: FilterValue::String("NYC".into()),
                },
            ],
        });
    if count_total {
        query.count_total(true)
    } else {
        query
    }
}

#[tokio::test]
async fn vector_fallback_numeric_counting_honors_contract() {
    let tbl = make_table().await;
    let (nyc_id, _la_id) = seed_rows(&tbl).await;

    let interner = tbl.interner().get().await.unwrap();
    let refs = new_map();
    let ctx = FilterContext::new(interner, &refs);

    let query = vector_city_query(interner, true);
    let result = tbl
        .read_with_encoding(&query, &ctx, ResultEncoding::Id)
        .await
        .unwrap();

    assert_eq!(
        result.records.len(),
        1,
        "only the NYC row matches the residual city predicate"
    );
    match &result.records[0] {
        QueryRecord::Projection(slots, id) => {
            assert_eq!(*id, Some(nyc_id), "Projection must carry the source id");
            assert!(
                matches!(slots.get(&OutputSlot(0)), Some(DVal::String(city)) if city.as_str() == "NYC"),
                "expected slot 0 city NYC, got {:?}",
                slots.get(&OutputSlot(0))
            );
        }
        other => panic!("expected numeric Projection row, got {other:?}"),
    }
}

#[tokio::test]
async fn vector_fallback_local_streaming_honors_contract() {
    let tbl = make_table().await;
    let _ = seed_rows(&tbl).await;

    let interner = tbl.interner().get().await.unwrap();
    let refs = new_map();
    let ctx = FilterContext::new(interner, &refs);

    let query = vector_city_query(interner, false);
    let result = tbl.read(&query, &ctx).await.unwrap();

    assert_eq!(
        result.records.len(),
        1,
        "only the NYC row matches the residual city predicate"
    );
    match &result.records[0] {
        QueryRecord::Direct(_) => assert_eq!(
            result.records[0].get_value_str("city"),
            Some("NYC"),
            "local streaming fallback must keep the Direct name-keyed city"
        ),
        other => panic!("expected Direct row, got {other:?}"),
    }
}
