//! A read through an index does work that follows its answer, not the table:
//! the rows fetched stay the same at 100 and at 10 000 rows.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use shamir_engine_query::query::filter::eval_context::FilterContext;
use shamir_engine_query::query::filter::read_budget::ReadByteMeter;
use shamir_query_types::filter::{Filter, FilterValue};
use shamir_query_types::read::FieldId;
use shamir_query_types::read::{Pagination, QueryRecord, QueryResult, ReadQuery};
use shamir_storage::error::DbError;
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::Store;
use shamir_tx::{IsolationLevel, TxContext, TxId};
use shamir_types::types::common::new_map;
use shamir_types::types::value::{InnerValue, QueryValue};

use crate::support::test_seams::test_support::filter_field_target::field_target;
use crate::validator_bound::validator_db::{self_full_scans, ValidatorDb};
use crate::TableManager;

const SIZES: [i64; 2] = [100, 10_000];

#[derive(Default)]
struct Fetched(AtomicU64);

impl ReadByteMeter for Fetched {
    fn charge(&self, _bytes: u64) -> Result<(), DbError> {
        Ok(())
    }
    fn charge_record(&self, _record: &QueryRecord) -> Result<(), DbError> {
        Ok(())
    }
    fn credit_survivors(&self, _records: &[QueryRecord]) {}
    fn viewed(&self, rows: u64) {
        self.0.fetch_add(rows, Ordering::Relaxed);
    }
}

enum Index {
    Hash,
    Unique,
    Sorted,
}

/// Rows `{k: i, group: "a"}` for `i` in `0..n`, with `k` indexed as asked and
/// `group` by a regular index.
async fn table(n: i64, index: Index) -> TableManager {
    let data: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let info: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let tbl = TableManager::create("t".into(), data, info).await.unwrap();
    let interner = tbl.interner().get().await.unwrap();
    let k = interner.touch_ind("k").unwrap().into_key();
    let group = interner.touch_ind("group").unwrap().into_key();
    tbl.interner().persist().await.unwrap();
    for i in 0..n {
        let mut row = new_map();
        row.insert(k.clone(), InnerValue::Int(i));
        row.insert(group.clone(), InnerValue::Str("a".into()));
        tbl.insert(&InnerValue::Map(row)).await.unwrap();
    }
    match index {
        Index::Hash => tbl.create_index("by_k", &["k"]).await.unwrap(),
        Index::Unique => tbl.create_unique_index("by_k", &["k"]).await.unwrap(),
        Index::Sorted => tbl.create_sorted_index("by_k", &["k"]).await.unwrap(),
    }
    tbl.create_index("by_group", &["group"]).await.unwrap();
    tbl
}

/// The answer and the number of rows fetched for it.
async fn read(tbl: &TableManager, query: &ReadQuery) -> (QueryResult, u64) {
    let interner = tbl.interner().get().await.unwrap();
    let refs = new_map();
    let fetched = Fetched::default();
    let ctx = FilterContext::new(interner, &refs).with_row_byte_meter(Some(&fetched));
    let result = tbl.read(query, &ctx).await.unwrap();
    (result, fetched.0.load(Ordering::Relaxed))
}

async fn on(tbl: &TableManager, filter: impl FnOnce(&Field<'_>) -> Filter) -> ReadQuery {
    let interner = tbl.interner().get().await.unwrap();
    ReadQuery::new("t").filter(filter(&|name| field_target(interner, name)))
}

type Field<'a> = dyn Fn(&str) -> shamir_query_types::read::FieldTarget + 'a;

#[tokio::test]
async fn eq_and_in_use_a_unique_or_a_sorted_index() {
    for n in SIZES {
        for index in [Index::Unique, Index::Sorted] {
            let tbl = table(n, index).await;
            let eq = on(&tbl, |f| Filter::Eq {
                field: f("k"),
                value: FilterValue::Int(7),
            })
            .await;
            let (result, fetched) = read(&tbl, &eq).await;
            assert_eq!((result.records.len(), fetched), (1, 1), "eq, {n} rows");
            assert!(result.stats.unwrap().index_used.is_some());

            let either = on(&tbl, |f| Filter::In {
                field: f("k"),
                values: vec![FilterValue::Int(7), FilterValue::Float(9.0)],
            })
            .await;
            let (result, fetched) = read(&tbl, &either).await;
            assert_eq!((result.records.len(), fetched), (2, 2), "in, {n} rows");
        }
    }
}

#[tokio::test]
async fn both_bounds_of_a_range_narrow_the_index_walk() {
    for n in SIZES {
        let tbl = table(n, Index::Sorted).await;
        let window = on(&tbl, |f| Filter::And {
            filters: vec![
                Filter::Gte {
                    field: f("k"),
                    value: FilterValue::Int(10),
                },
                Filter::Lt {
                    field: f("k"),
                    value: FilterValue::Int(20),
                },
            ],
        })
        .await;
        let (result, fetched) = read(&tbl, &window).await;
        assert_eq!(result.records.len(), 10, "{n} rows");
        // The strict bound is rechecked on its own edge row.
        assert_eq!(fetched, 11, "{n} rows");
    }
}

#[tokio::test]
async fn a_limit_stops_the_fetching() {
    for n in SIZES {
        let tbl = table(n, Index::Hash).await;
        let mut page = on(&tbl, |f| Filter::Eq {
            field: f("group"),
            value: FilterValue::String("a".into()),
        })
        .await;
        page.pagination = Pagination::LimitOffset {
            limit: Some(20),
            offset: 0,
        };
        let (result, fetched) = read(&tbl, &page).await;
        assert_eq!(result.records.len(), 20, "{n} rows");
        // The page, one row for `has_next`, rounded up to the smallest chunk.
        assert!(fetched <= 32, "{n} rows: fetched {fetched}");
        assert!(result.pagination.unwrap().has_next);
    }
}

#[tokio::test]
async fn the_unique_rule_probe_reads_no_rows_when_an_index_answers() {
    for n in SIZES {
        for index in [Index::Hash, Index::Unique] {
            let tbl = table(n, index).await;
            let interner = tbl.interner().get().await.unwrap();
            let k = interner.touch_ind("k").unwrap().into_key();
            let field = FieldId::new(k.id()).unwrap();
            let tx = TxContext::new(TxId::new(1), 0, u64::MAX, IsolationLevel::Snapshot);
            let db = ValidatorDb::new(&tx, &tbl, None);
            let before = self_full_scans();
            let free = QueryValue::Int(n + 1);
            assert!(!db.exists_in_self(field, &free, None).await.unwrap());
            let taken = QueryValue::Int(7);
            assert!(db.exists_in_self(field, &taken, None).await.unwrap());
            assert_eq!(self_full_scans(), before, "{n} rows");
        }
    }
}
