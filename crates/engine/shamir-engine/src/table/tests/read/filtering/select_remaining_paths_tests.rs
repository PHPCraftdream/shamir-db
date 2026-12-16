//! Remaining SELECT paths must retain batch refs and fresh ForEach params.

use std::sync::Arc;

use shamir_funclib::scalar_resolver::ScalarResolver;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::val::{self, NavStepInput};
use shamir_query_builder::write::field_dictionary::{FieldId, FieldResolver, LocalFieldDictionary};
use shamir_query_builder::{filter, select, Query};
use shamir_storage::error::{DbError, DbResult};
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::{RecordKey, Store};
use shamir_tx::{MvccStore, RepoTxGate, Retention};
use shamir_types::access::Actor;
use shamir_types::types::common::new_map;
use shamir_types::types::value::{InnerValue, QueryValue};
use std::rc::Rc;

use crate::query::batch::{execute_batch_unchecked, BatchResolver, TableResolver};
use crate::query::read::QueryResult;
use crate::query::TableRef;
use crate::table::TableManager;

async fn rows_scope(table: &TableManager, fields: &[&str]) -> Rc<LocalFieldDictionary> {
    let interner = table.interner().get().await.unwrap();
    let pairs: Vec<(&str, FieldId)> = fields
        .iter()
        .map(|name| {
            (
                *name,
                FieldId::new(
                    interner
                        .get_ind(name)
                        .unwrap_or_else(|| panic!("field {name:?} not interned for test query"))
                        .id(),
                )
                .expect("nonzero field id"),
            )
        })
        .collect();
    Rc::new(LocalFieldDictionary::from_pairs(pairs).unwrap())
}

/// The legacy wrapper has no batch bindings, even for nested SELECT arguments.
/// Previously these queries succeeded with Null (or hid bindings in unused branches).
#[test]
fn legacy_select_rejects_nested_external_bindings() {
    let interner = shamir_types::core::interner::Interner::default();
    interner.touch_ind("v").unwrap();
    interner.touch_ind("m").unwrap();
    let scope = {
        let pairs: Vec<(&str, FieldId)> = ["v", "m"]
            .iter()
            .map(|name| {
                (
                    *name,
                    FieldId::new(interner.get_ind(name).unwrap().id()).unwrap(),
                )
            })
            .collect();
        Rc::new(LocalFieldDictionary::from_pairs(pairs).unwrap())
    };
    let records = vec![(
        shamir_types::types::record_id::RecordId::new(),
        InnerValue::Null,
    )];
    for binding in [
        val::qref_steps(
            1,
            vec![
                shamir_query_types::read::NavStep::Index(0),
                shamir_query_types::read::NavStep::Field(
                    FieldId::new(interner.get_ind("m").unwrap().id()).unwrap(),
                ),
            ],
        ),
        val::param(0),
    ] {
        let arguments = [
            val::add(val::lit(1), binding.clone()),
            val::lit(vec![binding.clone()]),
            val::func("math/max", [binding.clone()]),
            val::cond(
                filter::eq(&*scope, "v", 1).unwrap(),
                binding.clone(),
                val::lit(0),
            ),
            val::cond(
                filter::eq(&*scope, "v", 1).unwrap(),
                val::lit(0),
                binding.clone(),
            ),
            val::cond(filter::eq(&*scope, "v", binding), val::lit(1), val::lit(0)),
        ];
        for argument in arguments {
            let query = Query::from("rows")
                .with_scope(Rc::clone(&scope) as Rc<dyn FieldResolver>)
                .select([select::func("math/max", [argument], 0)])
                .build()
                .expect("fixture query lowers through scope");
            for input in [records.as_slice(), &[]] {
                let error = crate::query::read::exec::apply_select_value(
                    input,
                    &query.select,
                    &interner,
                    ScalarResolver::builtins_only(),
                )
                .unwrap_err();
                assert!(matches!(
                    error,
                    DbError::Validation(ref code) if code == "select_bindings_require_context"
                ));
            }
        }
    }
}

#[test]
fn legacy_select_preserves_fields_and_null_fallbacks() {
    let interner = shamir_types::core::interner::Interner::default();
    let mut map = new_map();
    map.insert(
        interner.touch_ind("v").unwrap().into_key(),
        InnerValue::Int(3),
    );
    let mut scope_pairs: Vec<(&str, FieldId)> = Vec::new();
    for name in ["v", "absent"] {
        interner.touch_ind(name).unwrap();
        scope_pairs.push((
            name,
            FieldId::new(interner.get_ind(name).unwrap().id()).unwrap(),
        ));
    }
    let scope = Rc::new(LocalFieldDictionary::from_pairs(scope_pairs).unwrap());
    let records = vec![(
        shamir_types::types::record_id::RecordId::new(),
        InnerValue::Map(map),
    )];
    let query = Query::from("rows")
        .with_scope(Rc::clone(&scope) as Rc<dyn FieldResolver>)
        .select([
            select::field(&*scope, "v").unwrap(),
            select::func(
                "math/max",
                [val::add(val::col(&*scope, "v").unwrap(), val::lit(7))],
                1,
            ),
            select::func("math/min", [val::col(&*scope, "absent").unwrap()], 2),
            select::func("missing/scalar", [val::col(&*scope, "v").unwrap()], 3),
        ])
        .build()
        .expect("fixture query lowers through scope");
    let result = crate::query::read::exec::apply_select_value(
        &records,
        &query.select,
        &interner,
        ScalarResolver::builtins_only(),
    )
    .unwrap();
    assert_eq!(result.len(), 1);
    let QueryValue::Map(row) = &result[0] else {
        panic!("expected projected map");
    };
    assert_eq!(row["v"].as_i64(), Some(3));
    assert_eq!(row["math/max"].as_i64(), Some(10));
    assert_eq!(row["math/min"], QueryValue::Null);
    assert_eq!(row["missing/scalar"], QueryValue::Null);
}

struct Resolver {
    table: TableManager,
}

#[async_trait::async_trait]
impl TableResolver for Resolver {
    async fn resolve(&self, table_ref: &TableRef) -> DbResult<TableManager> {
        assert_eq!(table_ref.table, "rows");
        Ok(self.table.clone())
    }
}

#[async_trait::async_trait]
impl BatchResolver for Resolver {
    async fn resolve_repo(&self, _repo_name: &str) -> DbResult<crate::tx::RepoCore> {
        // Read-only batches use the standalone table's MVCC store, not a repo drainer.
        Err(DbError::NotFound("standalone fixture has no repo".into()))
    }
}

async fn setup(temporal: bool) -> (Resolver, Option<Arc<MvccStore>>) {
    let data: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let info: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let mut table = TableManager::create("rows".into(), data, info)
        .await
        .unwrap();
    let mvcc = if temporal {
        let history: Arc<dyn Store> = Arc::new(InMemoryStore::new());
        let gate = Arc::new(RepoTxGate::fresh());
        let store = Arc::new(MvccStore::new(history, Arc::clone(&gate)));
        store.set_retention(Retention::keep_history()).unwrap();
        table = table
            .with_mvcc_store(Arc::clone(&store))
            .with_changefeed(gate);
        Some(store)
    } else {
        None
    };
    (Resolver { table }, mvcc)
}

async fn record(table: &TableManager, v: i64) -> InnerValue {
    let interner = table.interner().get().await.unwrap();
    let mut map = new_map();
    for (field, value) in [("v", v), ("m", 7), ("score", 10)] {
        map.insert(
            interner.touch_ind(field).unwrap().into_key(),
            InnerValue::Int(value),
        );
    }
    table.interner().persist().await.unwrap();
    InnerValue::Map(map)
}

fn projection(query: Query, params: bool, scope: &dyn FieldResolver) -> Query {
    let mut items = vec![
        select::field(scope, "v").unwrap(),
        select::func(
            "math/max",
            [val::add(
                val::col(scope, "v").unwrap(),
                val::qref(
                    1,
                    scope,
                    [NavStepInput::Index(0), NavStepInput::Key("m".into())],
                )
                .unwrap(),
            )],
            1,
        ),
    ];
    if params {
        items.push(select::func("math/min", [val::param(0)], 2));
    }
    query.select(items)
}

fn assert_path(result: &QueryResult, path: &str, returned: u64) {
    let stats = result.stats.as_ref().unwrap();
    assert_eq!(stats.index_used.as_deref(), Some(path));
    assert_eq!(stats.records_scanned, 1);
    assert_eq!(stats.records_returned, returned);
    assert!(result.corrupt_records.is_empty());
}

/// Counterfactual: without context binding, total is Null rather than v + 7,
/// and ForEach tags are Null. Reusing the first parameter binding yields [1, 1].
async fn check_batch_and_foreach(
    resolver: &Resolver,
    query: Query,
    path: &str,
    expected_values: &[i64],
    versions: &[u64],
) {
    let scope = rows_scope(&resolver.table, &["v", "m", "score"]).await;
    let mut batch = Batch::new();
    // Consumer first: only the SELECT dependency may stage it after q1.
    batch
        .try_query("q2", projection(query.clone(), false, &*scope))
        .unwrap();
    batch
        .try_query(
            "q1",
            Query::from("rows")
                .with_scope(std::rc::Rc::clone(&scope) as Rc<dyn FieldResolver>)
                .select([select::field(&*scope, "m").unwrap()]),
        )
        .unwrap();
    let response =
        execute_batch_unchecked(&batch.build(), resolver, None, None, Actor::System, "test")
            .await
            .unwrap();
    assert_eq!(response.results["q1"].records.len(), 1);
    assert_eq!(
        response.results["q1"].records[0].get_value_i64("m"),
        Some(7)
    );
    let result = &response.results["q2"];
    assert_path(result, path, u64::try_from(expected_values.len()).unwrap());
    assert_eq!(result.records.len(), expected_values.len());
    for (index, expected) in expected_values.iter().enumerate() {
        let row = &result.records[index];
        assert_eq!(row.get_value_i64("v"), Some(*expected));
        assert_eq!(row.get_value_i64("math/max"), Some(*expected + 7));
        if !versions.is_empty() {
            assert_eq!(row.get_value_u64("_version"), Some(versions[index]));
        }
    }

    let mut body = Batch::new();
    body.try_query("q2", projection(query, true, &*scope))
        .unwrap();
    body.try_query(
        "q1",
        Query::from("rows")
            .with_scope(std::rc::Rc::clone(&scope) as Rc<dyn FieldResolver>)
            .select([select::field(&*scope, "m").unwrap()]),
    )
    .unwrap();
    let mut outer = Batch::new();
    outer.for_each("loop", vec![val::lit(1), val::lit(2)], 0, body.build());
    let response =
        execute_batch_unchecked(&outer.build(), resolver, None, None, Actor::System, "test")
            .await
            .unwrap();
    let QueryValue::List(iterations) = response.results["loop"].value.as_ref().unwrap() else {
        panic!("expected iteration list");
    };
    assert_eq!(iterations.len(), 2);
    for (index, tag) in [1, 2].into_iter().enumerate() {
        let QueryValue::Map(results) = &iterations[index] else {
            panic!("expected result map");
        };
        let QueryValue::Map(result) = &results["q2"] else {
            panic!("expected query result");
        };
        let QueryValue::List(rows) = &result["records"] else {
            panic!("expected records");
        };
        assert_eq!(rows.len(), expected_values.len());
        for (row_index, expected) in expected_values.iter().enumerate() {
            let QueryValue::Map(row) = &rows[row_index] else {
                panic!("expected projected row");
            };
            assert_eq!(row["v"], QueryValue::Int(*expected));
            assert_eq!(row["math/max"], QueryValue::Int(*expected + 7));
            assert_eq!(row["math/min"], QueryValue::Int(tag));
            if !versions.is_empty() {
                assert_eq!(
                    row["_version"],
                    QueryValue::Int(i64::try_from(versions[row_index]).unwrap()),
                );
            }
        }
    }
}

#[tokio::test]
async fn equality_index_select_context_general_and_limit() {
    let (resolver, _) = setup(false).await;
    resolver.table.create_index("v_idx", &["v"]).await.unwrap();
    resolver
        .table
        .insert(&record(&resolver.table, 3).await)
        .await
        .unwrap();
    for limited in [false, true] {
        let mut query = Query::from("rows")
            .with_scope(rows_scope(&resolver.table, &["v"]).await)
            .where_eq("v", 3);
        if limited {
            query = query.limit(1);
        }
        check_batch_and_foreach(&resolver, query, "v_idx", &[3], &[]).await;
    }
}

#[tokio::test]
async fn sorted_index_select_context_range_limit_order_and_seek() {
    let (resolver, _) = setup(false).await;
    resolver
        .table
        .create_sorted_index("score_idx", &["score"])
        .await
        .unwrap();
    resolver
        .table
        .insert(&record(&resolver.table, 3).await)
        .await
        .unwrap();
    let index = resolver.table.sorted_indexes().iter_indexes()[0].name_interned;
    for limited in [false, true] {
        let mut query = Query::from("rows")
            .with_scope(rows_scope(&resolver.table, &["score"]).await)
            .where_between("score", 0, 20);
        if limited {
            query = query.limit(1);
        }
        check_batch_and_foreach(&resolver, query, &format!("sorted_idx_{index}"), &[3], &[]).await;
    }
    check_batch_and_foreach(
        &resolver,
        Query::from("rows")
            .with_scope(rows_scope(&resolver.table, &["score"]).await)
            .order_by_asc("score")
            .limit(1),
        &format!("sorted_idx_{index}_first_k"),
        &[3],
        &[],
    )
    .await;
    check_batch_and_foreach(
        &resolver,
        Query::from("rows")
            .with_scope(rows_scope(&resolver.table, &["score"]).await)
            .order_by_asc("score")
            .after(vec![QueryValue::Int(0)], Some(1)),
        &format!("sorted_idx_{index}_keyset"),
        &[3],
        &[],
    )
    .await;
}

#[tokio::test]
async fn asof_select_context_general_limit_and_topk() {
    let (resolver, mvcc) = setup(true).await;
    let mvcc = mvcc.unwrap();
    let id = resolver
        .table
        .insert(&record(&resolver.table, 3).await)
        .await
        .unwrap();
    let old = mvcc.version_of(id.as_bytes());
    mvcc.set_versioned(
        RecordKey::from_slice(id.as_bytes()),
        record(&resolver.table, 5).await.to_bytes().unwrap(),
    )
    .await
    .unwrap();
    for mode in 0..3 {
        let mut query = Query::from("rows")
            .with_scope(rows_scope(&resolver.table, &["v"]).await)
            .as_of_version(old);
        if mode == 1 {
            query = query.limit(1);
        } else if mode == 2 {
            // No sorted index: ORDER BY + LIMIT must use the inline temporal heap.
            query = query.order_by_asc("v").limit(1);
        }
        check_batch_and_foreach(&resolver, query, "temporal_asof", &[3], &[]).await;
    }
}

#[tokio::test]
async fn asof_keyset_select_context() {
    let (resolver, mvcc) = setup(true).await;
    let mvcc = mvcc.unwrap();
    resolver
        .table
        .create_sorted_index("score_idx", &["score"])
        .await
        .unwrap();
    let id = resolver
        .table
        .insert(&record(&resolver.table, 3).await)
        .await
        .unwrap();
    let version = mvcc.version_of(id.as_bytes());
    let index = resolver.table.sorted_indexes().iter_indexes()[0].name_interned;
    check_batch_and_foreach(
        &resolver,
        Query::from("rows")
            .with_scope(rows_scope(&resolver.table, &["score"]).await)
            .as_of_version(version)
            .order_by_asc("score")
            .after(vec![QueryValue::Int(0)], Some(1)),
        &format!("sorted_idx_{index}_asof_keyset"),
        &[3],
        &[],
    )
    .await;
}

#[tokio::test]
async fn history_select_context_projects_each_version() {
    let (resolver, mvcc) = setup(true).await;
    let mvcc = mvcc.unwrap();
    let id = resolver
        .table
        .insert(&record(&resolver.table, 3).await)
        .await
        .unwrap();
    let old = mvcc.version_of(id.as_bytes());
    let new = mvcc
        .set_versioned(
            RecordKey::from_slice(id.as_bytes()),
            record(&resolver.table, 5).await.to_bytes().unwrap(),
        )
        .await
        .unwrap();
    check_batch_and_foreach(
        &resolver,
        Query::from("rows").history(),
        "temporal_history",
        &[3, 5],
        &[old, new],
    )
    .await;
}
