//! Equal sort values come by record id, in the direction of the last ORDER BY
//! item, on every read path, so pages of one path continue pages of another.

use std::sync::Arc;

use super::index_parity_tests::{names, read, table};
use crate::support::test_seams::test_support::filter_field_target::field_target;
use crate::TableManager;
use shamir_engine_query::query::filter::eval_context::FilterContext;
use shamir_query_types::read::{At, OrderBy, Pagination, ReadQuery, Temporal};
use shamir_query_types::write::DVal;
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::Store;
use shamir_tx::{IsolationLevel, MvccStore, RepoTxGate, Retention, TxContext, TxId};
use shamir_types::types::common::new_map;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::{InnerValue, QueryValue};

#[derive(Clone, Copy, Debug)]
enum Path {
    Latest,
    Tx,
    AsOf,
}

const PATHS: [Path; 3] = [Path::Latest, Path::Tx, Path::AsOf];

/// A row's name, id and keyset value.
type Row = (&'static str, RecordId, DVal);

struct Fixture {
    tbl: TableManager,
    version: u64,
    /// In ascending answer order.
    rows: Vec<Row>,
}

/// An MVCC table with a sorted index on `n`: ties of both number types,
/// nulls and rows without the field.
async fn fixture() -> Fixture {
    let store = || -> Arc<dyn Store> { Arc::new(InMemoryStore::new()) };
    let base = TableManager::create("data".into(), store(), store())
        .await
        .unwrap();
    let gate = Arc::new(RepoTxGate::fresh());
    let mvcc = Arc::new(MvccStore::new(store(), Arc::clone(&gate)));
    mvcc.set_retention(Retention::keep_history()).unwrap();
    let tbl = base
        .with_mvcc_store(mvcc)
        .with_changefeed(Arc::clone(&gate));
    let interner = tbl.interner().get().await.unwrap();
    let k = interner.touch_ind("k").unwrap().into_key();
    let n = interner.touch_ind("n").unwrap().into_key();
    tbl.interner().persist().await.unwrap();
    tbl.create_sorted_index("n_idx", &["n"]).await.unwrap();

    let two = || (Some(InnerValue::Int(2)), 1, DVal::Int(2));
    let none = |value| (value, 3, DVal::Null);
    let cases = [
        ("a", two()),
        ("null1", none(Some(InnerValue::Null))),
        ("b", (Some(InnerValue::F64(2.0)), 1, DVal::Float(2.0))),
        ("low", (Some(InnerValue::Int(1)), 0, DVal::Int(1))),
        ("absent1", none(None)),
        ("c", two()),
        ("high", (Some(InnerValue::Int(3)), 2, DVal::Int(3))),
        ("null2", none(Some(InnerValue::Null))),
        ("d", two()),
        ("absent2", none(None)),
    ];
    let mut ranked: Vec<(u8, Row)> = Vec::new();
    for (name, (value, rank, key)) in cases {
        let mut map = new_map();
        map.insert(k.clone(), InnerValue::Str(name.into()));
        if let Some(value) = value {
            map.insert(n.clone(), value);
        }
        let id = tbl.insert(&InnerValue::Map(map)).await.unwrap();
        ranked.push((rank, (name, id, key)));
    }
    ranked.sort_by_key(|(rank, (_, id, _))| (*rank, *id));
    Fixture {
        version: gate.last_committed(),
        rows: ranked.into_iter().map(|(_, row)| row).collect(),
        tbl,
    }
}

async fn page(f: &Fixture, path: Path, desc: bool, pagination: Pagination) -> Vec<String> {
    let interner = f.tbl.interner().get().await.unwrap();
    let n = field_target(interner, "n");
    let order = if desc {
        OrderBy::desc(n)
    } else {
        OrderBy::asc(n)
    };
    let mut query = ReadQuery::new("data")
        .order_by(order)
        .pagination(pagination);
    match path {
        Path::Latest => names(&read(&f.tbl, &query).await),
        Path::AsOf => {
            query.temporal = Temporal::AsOf {
                at: At::Version(f.version),
            };
            names(&read(&f.tbl, &query).await)
        }
        Path::Tx => {
            let refs = new_map();
            let ctx = FilterContext::new(interner, &refs);
            let tx = TxContext::new(TxId::new(1), 0, f.version, IsolationLevel::Snapshot);
            names(&f.tbl.read_tx(&query, &ctx, Some(&tx)).await.unwrap())
        }
    }
}

/// With default NULLS placement a descending answer is the exact reverse.
fn expected(f: &Fixture, desc: bool) -> Vec<String> {
    let mut rows: Vec<String> = f.rows.iter().map(|row| row.0.to_string()).collect();
    if desc {
        rows.reverse();
    }
    rows
}

#[tokio::test]
async fn limit_offset_pages_order_ties_alike_on_every_path() {
    let f = fixture().await;
    for desc in [false, true] {
        let want = expected(&f, desc);
        for path in PATHS {
            assert_eq!(page(&f, path, desc, Pagination::None).await, want);
            for (offset, name) in want.iter().enumerate() {
                let one = Pagination::LimitOffset {
                    limit: Some(1),
                    offset: offset as u64,
                };
                assert_eq!(
                    page(&f, path, desc, one).await,
                    std::slice::from_ref(name),
                    "{path:?}, desc {desc}, offset {offset}"
                );
            }
        }
    }
}

#[tokio::test]
async fn keyset_pages_of_one_continue_across_every_pair_of_paths() {
    let f = fixture().await;
    for desc in [false, true] {
        let want = expected(&f, desc);
        for first in PATHS {
            for second in PATHS {
                let top = Pagination::LimitOffset {
                    limit: Some(1),
                    offset: 0,
                };
                let mut got = page(&f, first, desc, top).await;
                for step in 1..=want.len() {
                    let Some(last) = got.last() else { break };
                    let row = f.rows.iter().find(|row| row.0 == last).unwrap();
                    let after =
                        Pagination::after_with_id(vec![row.2.clone()], Some(1), Some(row.1));
                    let path = if step % 2 == 0 { first } else { second };
                    let next = page(&f, path, desc, after).await;
                    if next.is_empty() {
                        break;
                    }
                    got.extend(next);
                }
                assert_eq!(got, want, "{first:?} then {second:?}, desc {desc}");
            }
        }
    }
}

/// A large integer and a float that round to one value are two numbers.
#[tokio::test]
async fn a_large_integer_is_not_rounded_to_a_float() {
    let big = match QueryValue::from((1u64 << 63) + 1) {
        QueryValue::Big(big) => InnerValue::Big(big),
        other => panic!("expected a big integer, got {other:?}"),
    };
    let rows = [
        ("big", big),
        ("float", InnerValue::F64(9_223_372_036_854_775_808.0)),
    ];
    for index in ["none", "sorted"] {
        let tbl = table(index, &rows, false).await;
        let n = field_target(tbl.interner().get().await.unwrap(), "n");
        let asc = ReadQuery::new("data").order_by(OrderBy::asc(n));
        assert_eq!(names(&read(&tbl, &asc).await), ["float", "big"], "{index}");
        let after = asc.pagination(Pagination::after(
            vec![DVal::Float(9_223_372_036_854_775_808.0)],
            Some(5),
        ));
        if index == "sorted" {
            assert_eq!(names(&read(&tbl, &after).await), ["big"]);
        }
    }
}
