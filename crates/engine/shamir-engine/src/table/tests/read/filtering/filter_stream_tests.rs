//! Integration tests for TableManager::filter_stream.
//!
//! Each test: filter (built via `shamir_query_builder::filter`) → compile →
//! filter_stream over real table → check results.

#![allow(deprecated)] // test-only stream collectors (collect_filter_stream) are deprecated by design

use crate::db_instance::db_instance::DbInstance;
use crate::query::filter::eval_context::FilterContext;
use crate::query::read::{QueryRecord, QueryResult};
use crate::repo::RepoConfig;
use crate::table::TableConfig;
use shamir_engine_repo::repo_types::BoxRepoFactory;
use shamir_engine_table::test_support::schema_test_helpers::query_value_to_inner_tracked;
use shamir_engine_table::test_support::stream_utils::collect_filter_stream;
use shamir_query_builder::filter::{and, eq, gt, gte, in_, lt, lte, ne, not, not_in, or};
use shamir_query_builder::val::{qref, NavStepInput};
use shamir_query_builder::write::field_dictionary::{FieldId, LocalFieldDictionary};
use shamir_types::mpack;
use shamir_types::types::common::new_map;
use std::rc::Rc;

async fn rows_scope(table: &crate::table::TableManager) -> Rc<LocalFieldDictionary> {
    // Row fields plus every nav-key spelling used by qref steps below.
    let fields = [
        "name",
        "status",
        "age",
        "score",
        "min_score",
        "min_age",
        "cutoff",
        "score_threshold",
        "max_age",
        "min",
        "max",
        "allowed",
        "threshold",
        "val",
        "n",
        "s",
    ];
    let interner = table.interner().get().await.unwrap();
    let pairs: Vec<(&str, FieldId)> = fields
        .iter()
        .map(|name| {
            (
                *name,
                FieldId::new(interner.touch_ind(name).unwrap().into_key().id())
                    .expect("nonzero field id"),
            )
        })
        .collect();
    table.interner().persist().await.unwrap();
    Rc::new(LocalFieldDictionary::from_pairs(pairs).unwrap())
}

/// Create a DbInstance with one "users" table, insert test records, return the table manager.
async fn setup_table_with_users() -> crate::table::TableManager {
    let repo_config = RepoConfig {
        name: "default".to_string(),
        factory: BoxRepoFactory::in_memory(),
        tables: vec![TableConfig::new("users")],
    };
    let db = DbInstance::with_repos(vec![repo_config]).await.unwrap();
    let table = db.get_table("default", "users").await.unwrap();

    // Insert 5 users with different attributes
    let records = vec![
        mpack!({"name": "Alice", "age": 30, "status": "active",   "score": 95}),
        mpack!({"name": "Bob",   "age": 25, "status": "active",   "score": 60}),
        mpack!({"name": "Carol", "age": 35, "status": "inactive", "score": 80}),
        mpack!({"name": "Dave",  "age": 22, "status": "active",   "score": 45}),
        mpack!({"name": "Eve",   "age": 28, "status": "deleted",  "score": 70}),
    ];

    let interner = table.interner().get().await.unwrap();
    for record in records {
        let (inner, _) = query_value_to_inner_tracked(&record, interner).expect("intern");
        table.insert(&inner).await.unwrap();
    }

    table
}

/// Extract name strings from filtered results using the interner
async fn extract_names(
    table: &crate::table::TableManager,
    results: &[(
        shamir_types::types::record_id::RecordId,
        shamir_types::types::value::InnerValue,
    )],
) -> Vec<String> {
    let interner = table.interner().get().await.unwrap();
    let name_key = interner.get_ind("name").unwrap();
    let mut names = Vec::new();
    for (_id, record) in results {
        if let shamir_types::types::value::InnerValue::Map(map) = record {
            if let Some(shamir_types::types::value::InnerValue::Str(name)) = map.get(&name_key) {
                names.push(name.clone());
            }
        }
    }
    names.sort();
    names
}

// ============================================================================
// Eq
// ============================================================================

#[tokio::test]
async fn test_filter_stream_eq_status_active() {
    let table = setup_table_with_users().await;
    let refs = new_map();
    let interner = table.interner().get().await.unwrap();
    let ctx = FilterContext::new(interner, &refs);
    let scope = rows_scope(&table).await;

    let filter = eq(&*scope, "status", "active").unwrap();
    let results = collect_filter_stream(table.filter_stream(100, &filter, &ctx).await.unwrap())
        .await
        .unwrap();

    assert_eq!(results.len(), 3);
    let names = extract_names(&table, &results).await;
    assert_eq!(names, vec!["Alice", "Bob", "Dave"]);
}

#[tokio::test]
async fn test_filter_stream_eq_no_match() {
    let table = setup_table_with_users().await;
    let refs = new_map();
    let interner = table.interner().get().await.unwrap();
    let ctx = FilterContext::new(interner, &refs);
    let scope = rows_scope(&table).await;

    let filter = eq(&*scope, "status", "banned").unwrap();
    let results = collect_filter_stream(table.filter_stream(100, &filter, &ctx).await.unwrap())
        .await
        .unwrap();

    assert_eq!(results.len(), 0);
}

// ============================================================================
// Gt, Lt, Gte, Lte
// ============================================================================

#[tokio::test]
async fn test_filter_stream_gt_age() {
    let table = setup_table_with_users().await;
    let refs = new_map();
    let interner = table.interner().get().await.unwrap();
    let ctx = FilterContext::new(interner, &refs);
    let scope = rows_scope(&table).await;

    let filter = gt(&*scope, "age", 28).unwrap();
    let results = collect_filter_stream(table.filter_stream(100, &filter, &ctx).await.unwrap())
        .await
        .unwrap();

    // Alice(30), Carol(35)
    assert_eq!(results.len(), 2);
    let names = extract_names(&table, &results).await;
    assert_eq!(names, vec!["Alice", "Carol"]);
}

#[tokio::test]
async fn test_filter_stream_lte_age() {
    let table = setup_table_with_users().await;
    let refs = new_map();
    let interner = table.interner().get().await.unwrap();
    let ctx = FilterContext::new(interner, &refs);
    let scope = rows_scope(&table).await;

    let filter = lte(&*scope, "age", 25).unwrap();
    let results = collect_filter_stream(table.filter_stream(100, &filter, &ctx).await.unwrap())
        .await
        .unwrap();

    // Bob(25), Dave(22)
    assert_eq!(results.len(), 2);
    let names = extract_names(&table, &results).await;
    assert_eq!(names, vec!["Bob", "Dave"]);
}

// ============================================================================
// And
// ============================================================================

#[tokio::test]
async fn test_filter_stream_and() {
    let table = setup_table_with_users().await;
    let refs = new_map();
    let interner = table.interner().get().await.unwrap();
    let ctx = FilterContext::new(interner, &refs);
    let scope = rows_scope(&table).await;

    let filter = and([
        eq(&*scope, "status", "active").unwrap(),
        gte(&*scope, "score", 60).unwrap(),
    ]);
    let results = collect_filter_stream(table.filter_stream(100, &filter, &ctx).await.unwrap())
        .await
        .unwrap();

    // Alice(active, 95), Bob(active, 60) — Dave(active, 45) excluded by score
    assert_eq!(results.len(), 2);
    let names = extract_names(&table, &results).await;
    assert_eq!(names, vec!["Alice", "Bob"]);
}

// ============================================================================
// Or
// ============================================================================

#[tokio::test]
async fn test_filter_stream_or() {
    let table = setup_table_with_users().await;
    let refs = new_map();
    let interner = table.interner().get().await.unwrap();
    let ctx = FilterContext::new(interner, &refs);
    let scope = rows_scope(&table).await;

    let filter = or([
        eq(&*scope, "status", "deleted").unwrap(),
        gt(&*scope, "age", 34).unwrap(),
    ]);
    let results = collect_filter_stream(table.filter_stream(100, &filter, &ctx).await.unwrap())
        .await
        .unwrap();

    // Eve(deleted), Carol(35)
    assert_eq!(results.len(), 2);
    let names = extract_names(&table, &results).await;
    assert_eq!(names, vec!["Carol", "Eve"]);
}

// ============================================================================
// Not
// ============================================================================

#[tokio::test]
async fn test_filter_stream_not() {
    let table = setup_table_with_users().await;
    let refs = new_map();
    let interner = table.interner().get().await.unwrap();
    let ctx = FilterContext::new(interner, &refs);
    let scope = rows_scope(&table).await;

    let filter = not(eq(&*scope, "status", "active").unwrap());
    let results = collect_filter_stream(table.filter_stream(100, &filter, &ctx).await.unwrap())
        .await
        .unwrap();

    // Carol(inactive), Eve(deleted)
    assert_eq!(results.len(), 2);
    let names = extract_names(&table, &results).await;
    assert_eq!(names, vec!["Carol", "Eve"]);
}

// ============================================================================
// Ne
// ============================================================================

#[tokio::test]
async fn test_filter_stream_ne() {
    let table = setup_table_with_users().await;
    let refs = new_map();
    let interner = table.interner().get().await.unwrap();
    let ctx = FilterContext::new(interner, &refs);
    let scope = rows_scope(&table).await;

    let filter = ne(&*scope, "status", "active").unwrap();
    let results = collect_filter_stream(table.filter_stream(100, &filter, &ctx).await.unwrap())
        .await
        .unwrap();

    // Carol(inactive), Eve(deleted)
    assert_eq!(results.len(), 2);
    let names = extract_names(&table, &results).await;
    assert_eq!(names, vec!["Carol", "Eve"]);
}

// ============================================================================
// Nested: And + Or
// ============================================================================

#[tokio::test]
async fn test_filter_stream_nested_and_or() {
    let table = setup_table_with_users().await;
    let refs = new_map();
    let interner = table.interner().get().await.unwrap();
    let ctx = FilterContext::new(interner, &refs);
    let scope = rows_scope(&table).await;

    // (status == "active" AND score >= 60) OR (status == "inactive")
    let filter = or([
        and([
            eq(&*scope, "status", "active").unwrap(),
            gte(&*scope, "score", 60).unwrap(),
        ]),
        eq(&*scope, "status", "inactive").unwrap(),
    ]);
    let results = collect_filter_stream(table.filter_stream(100, &filter, &ctx).await.unwrap())
        .await
        .unwrap();

    // Alice(active,95), Bob(active,60), Carol(inactive)
    assert_eq!(results.len(), 3);
    let names = extract_names(&table, &results).await;
    assert_eq!(names, vec!["Alice", "Bob", "Carol"]);
}

// ============================================================================
// Triple nesting: Not + Or + And
// ============================================================================

#[tokio::test]
async fn test_filter_stream_triple_nesting() {
    let table = setup_table_with_users().await;
    let refs = new_map();
    let interner = table.interner().get().await.unwrap();
    let ctx = FilterContext::new(interner, &refs);
    let scope = rows_scope(&table).await;

    // NOT ( (status == "deleted") OR (status == "inactive" AND score < 90) )
    // Excluded: Eve(deleted), Carol(inactive, score 80 < 90)
    // Remaining: Alice, Bob, Dave
    let filter = not(or([
        eq(&*scope, "status", "deleted").unwrap(),
        and([
            eq(&*scope, "status", "inactive").unwrap(),
            lt(&*scope, "score", 90).unwrap(),
        ]),
    ]));
    let results = collect_filter_stream(table.filter_stream(100, &filter, &ctx).await.unwrap())
        .await
        .unwrap();

    assert_eq!(results.len(), 3);
    let names = extract_names(&table, &results).await;
    assert_eq!(names, vec!["Alice", "Bob", "Dave"]);
}

// ============================================================================
// Small batch size (tests multi-batch streaming)
// ============================================================================

#[tokio::test]
async fn test_filter_stream_small_batches() {
    let table = setup_table_with_users().await;
    let refs = new_map();
    let interner = table.interner().get().await.unwrap();
    let ctx = FilterContext::new(interner, &refs);
    let scope = rows_scope(&table).await;

    let filter = eq(&*scope, "status", "active").unwrap();
    // batch_size=2 forces multiple iterations over 5 records
    let results = collect_filter_stream(table.filter_stream(2, &filter, &ctx).await.unwrap())
        .await
        .unwrap();

    assert_eq!(results.len(), 3);
    let names = extract_names(&table, &results).await;
    assert_eq!(names, vec!["Alice", "Bob", "Dave"]);
}

// ============================================================================
// QueryRef in filter_stream
// ============================================================================

#[tokio::test]
async fn test_filter_stream_with_query_ref() {
    let table = setup_table_with_users().await;

    // Simulated resolved query result: a query "threshold" returned [{min_score: 70}]
    let mut refs = new_map();
    refs.insert(
        0,
        QueryResult::records_only(vec![QueryRecord::Direct(mpack!({"min_score": 70}))]),
    );

    let interner = table.interner().get().await.unwrap();
    let ctx = FilterContext::new(interner, &refs);
    let scope = rows_scope(&table).await;

    // score >= $query("@threshold[0].min_score")
    let filter = gte(
        &*scope,
        "score",
        qref(
            0,
            &*scope,
            [
                NavStepInput::Index(0),
                NavStepInput::Key("min_score".into()),
            ],
        )
        .unwrap(),
    )
    .unwrap();
    let results = collect_filter_stream(table.filter_stream(100, &filter, &ctx).await.unwrap())
        .await
        .unwrap();

    // Alice(95), Carol(80), Eve(70)
    assert_eq!(results.len(), 3);
    let names = extract_names(&table, &results).await;
    assert_eq!(names, vec!["Alice", "Carol", "Eve"]);
}

// ============================================================================
// All records (no filter match → empty)
// ============================================================================

#[tokio::test]
async fn test_filter_stream_all_excluded() {
    let table = setup_table_with_users().await;
    let refs = new_map();
    let interner = table.interner().get().await.unwrap();
    let ctx = FilterContext::new(interner, &refs);
    let scope = rows_scope(&table).await;

    // age > 100 — nobody
    let filter = gt(&*scope, "age", 100).unwrap();
    let results = collect_filter_stream(table.filter_stream(100, &filter, &ctx).await.unwrap())
        .await
        .unwrap();

    assert_eq!(results.len(), 0);
}

// ============================================================================
// All records match
// ============================================================================

#[tokio::test]
async fn test_filter_stream_all_match() {
    let table = setup_table_with_users().await;
    let refs = new_map();
    let interner = table.interner().get().await.unwrap();
    let ctx = FilterContext::new(interner, &refs);
    let scope = rows_scope(&table).await;

    // age > 0 — everyone
    let filter = gt(&*scope, "age", 0).unwrap();
    let results = collect_filter_stream(table.filter_stream(100, &filter, &ctx).await.unwrap())
        .await
        .unwrap();

    assert_eq!(results.len(), 5);
}

// ============================================================================
// Complex nested filters with QueryRef
// ============================================================================

#[tokio::test]
async fn test_filter_stream_query_ref_in_and() {
    let table = setup_table_with_users().await;

    // Two resolved queries:
    //   "config"  -> [{min_age: 25}]
    //   "scoring" -> [{cutoff: 60}]
    let mut refs = new_map();
    refs.insert(
        0,
        QueryResult::records_only(vec![QueryRecord::Direct(mpack!({"min_age": 25}))]),
    );
    refs.insert(
        1,
        QueryResult::records_only(vec![QueryRecord::Direct(mpack!({"cutoff": 60}))]),
    );

    let interner = table.interner().get().await.unwrap();
    let ctx = FilterContext::new(interner, &refs);
    let scope = rows_scope(&table).await;

    // age >= @config[0].min_age AND score >= @scoring[0].cutoff
    let filter = and([
        gte(
            &*scope,
            "age",
            qref(
                0,
                &*scope,
                [NavStepInput::Index(0), NavStepInput::Key("min_age".into())],
            )
            .unwrap(),
        )
        .unwrap(),
        gte(
            &*scope,
            "score",
            qref(
                1,
                &*scope,
                [NavStepInput::Index(0), NavStepInput::Key("cutoff".into())],
            )
            .unwrap(),
        )
        .unwrap(),
    ]);
    let results = collect_filter_stream(table.filter_stream(100, &filter, &ctx).await.unwrap())
        .await
        .unwrap();

    // Alice(30,95), Bob(25,60), Carol(35,80), Eve(28,70)
    // Dave excluded: age 22 < 25
    assert_eq!(results.len(), 4);
    let names = extract_names(&table, &results).await;
    assert_eq!(names, vec!["Alice", "Bob", "Carol", "Eve"]);
}

#[tokio::test]
async fn test_filter_stream_query_ref_in_or_with_literal() {
    let table = setup_table_with_users().await;

    // "vip_list" -> [{score_threshold: 90}]
    let mut refs = new_map();
    refs.insert(
        0,
        QueryResult::records_only(vec![QueryRecord::Direct(mpack!({"score_threshold": 90}))]),
    );

    let interner = table.interner().get().await.unwrap();
    let ctx = FilterContext::new(interner, &refs);
    let scope = rows_scope(&table).await;

    // (score >= @vip_list[0].score_threshold) OR (status == "deleted")
    let filter = or([
        gte(
            &*scope,
            "score",
            qref(
                0,
                &*scope,
                [
                    NavStepInput::Index(0),
                    NavStepInput::Key("score_threshold".into()),
                ],
            )
            .unwrap(),
        )
        .unwrap(),
        eq(&*scope, "status", "deleted").unwrap(),
    ]);
    let results = collect_filter_stream(table.filter_stream(100, &filter, &ctx).await.unwrap())
        .await
        .unwrap();

    // Alice(score 95 >= 90), Eve(deleted)
    assert_eq!(results.len(), 2);
    let names = extract_names(&table, &results).await;
    assert_eq!(names, vec!["Alice", "Eve"]);
}

#[tokio::test]
async fn test_filter_stream_not_query_ref() {
    let table = setup_table_with_users().await;

    // "limits" -> [{max_age: 30}]
    let mut refs = new_map();
    refs.insert(
        0,
        QueryResult::records_only(vec![QueryRecord::Direct(mpack!({"max_age": 30}))]),
    );

    let interner = table.interner().get().await.unwrap();
    let ctx = FilterContext::new(interner, &refs);
    let scope = rows_scope(&table).await;

    // NOT (age > @limits[0].max_age)
    // age > 30 is only Carol(35), so NOT gives everyone except Carol
    let filter = not(gt(
        &*scope,
        "age",
        qref(
            0,
            &*scope,
            [NavStepInput::Index(0), NavStepInput::Key("max_age".into())],
        )
        .unwrap(),
    )
    .unwrap());
    let results = collect_filter_stream(table.filter_stream(100, &filter, &ctx).await.unwrap())
        .await
        .unwrap();

    assert_eq!(results.len(), 4);
    let names = extract_names(&table, &results).await;
    assert_eq!(names, vec!["Alice", "Bob", "Dave", "Eve"]);
}

#[tokio::test]
async fn test_filter_stream_deep_nesting_with_multiple_query_refs() {
    let table = setup_table_with_users().await;

    // "age_range" -> [{min: 24, max: 31}]
    // "status_config" -> [{allowed: "active"}]
    let mut refs = new_map();
    refs.insert(
        0,
        QueryResult::records_only(vec![QueryRecord::Direct(mpack!({"min": 24, "max": 31}))]),
    );
    refs.insert(
        1,
        QueryResult::records_only(vec![QueryRecord::Direct(mpack!({"allowed": "active"}))]),
    );

    let interner = table.interner().get().await.unwrap();
    let ctx = FilterContext::new(interner, &refs);
    let scope = rows_scope(&table).await;

    // AND [
    //   status == @status_config[0].allowed,      -- must be "active"
    //   OR [
    //     age >= @age_range[0].min AND age <= @age_range[0].max,  -- 24..31
    //     NOT(score < 90)                          -- score >= 90
    //   ]
    // ]
    let filter = and([
        eq(
            &*scope,
            "status",
            qref(
                1,
                &*scope,
                [NavStepInput::Index(0), NavStepInput::Key("allowed".into())],
            )
            .unwrap(),
        )
        .unwrap(),
        or([
            and([
                gte(
                    &*scope,
                    "age",
                    qref(
                        0,
                        &*scope,
                        [NavStepInput::Index(0), NavStepInput::Key("min".into())],
                    )
                    .unwrap(),
                )
                .unwrap(),
                lte(
                    &*scope,
                    "age",
                    qref(
                        0,
                        &*scope,
                        [NavStepInput::Index(0), NavStepInput::Key("max".into())],
                    )
                    .unwrap(),
                )
                .unwrap(),
            ]),
            not(lt(&*scope, "score", 90).unwrap()),
        ]),
    ]);
    let results = collect_filter_stream(table.filter_stream(100, &filter, &ctx).await.unwrap())
        .await
        .unwrap();

    // Must be active: Alice(30), Bob(25), Dave(22)
    // Then OR branch:
    //   age in 24..31: Alice(30), Bob(25) — Dave(22) excluded
    //   OR score >= 90: Alice(95) — already in, Bob(60) no, Dave(45) no
    // Result: Alice(both branches), Bob(age branch)
    assert_eq!(results.len(), 2);
    let names = extract_names(&table, &results).await;
    assert_eq!(names, vec!["Alice", "Bob"]);
}

#[tokio::test]
async fn test_filter_stream_query_ref_missing_graceful() {
    let table = setup_table_with_users().await;

    // Empty refs — query ref can't resolve
    let refs = new_map();
    let interner = table.interner().get().await.unwrap();
    let ctx = FilterContext::new(interner, &refs);
    let scope = rows_scope(&table).await;

    // age >= @nonexistent[0].value — should not match anything (unresolvable ref)
    let filter = gte(
        &*scope,
        "age",
        qref(
            9,
            &*scope,
            [NavStepInput::Index(0), NavStepInput::Key("value".into())],
        )
        .unwrap(),
    )
    .unwrap();
    let results = collect_filter_stream(table.filter_stream(100, &filter, &ctx).await.unwrap())
        .await
        .unwrap();

    assert_eq!(results.len(), 0);
}

#[tokio::test]
async fn test_filter_stream_mixed_query_ref_field_ref_literal() {
    let table = setup_table_with_users().await;

    // "bonus" -> [{threshold: 50}]
    let mut refs = new_map();
    refs.insert(
        0,
        QueryResult::records_only(vec![QueryRecord::Direct(mpack!({"threshold": 50}))]),
    );

    let interner = table.interner().get().await.unwrap();
    let ctx = FilterContext::new(interner, &refs);
    let scope = rows_scope(&table).await;

    // AND [
    //   score >= @bonus[0].threshold,   -- QueryRef: score >= 50
    //   status != "deleted",            -- literal
    //   age > 23                        -- literal
    // ]
    let filter = and([
        gte(
            &*scope,
            "score",
            qref(
                0,
                &*scope,
                [
                    NavStepInput::Index(0),
                    NavStepInput::Key("threshold".into()),
                ],
            )
            .unwrap(),
        )
        .unwrap(),
        ne(&*scope, "status", "deleted").unwrap(),
        gt(&*scope, "age", 23).unwrap(),
    ]);
    let results = collect_filter_stream(table.filter_stream(100, &filter, &ctx).await.unwrap())
        .await
        .unwrap();

    // score>=50: Alice(95), Bob(60), Carol(80), Eve(70) — Dave(45) out
    // status!="deleted": Alice, Bob, Carol — Eve out
    // age>23: Alice(30), Bob(25), Carol(35) — all pass
    assert_eq!(results.len(), 3);
    let names = extract_names(&table, &results).await;
    assert_eq!(names, vec!["Alice", "Bob", "Carol"]);
}

// ============================================================================
// In / NotIn with literals
// ============================================================================

#[tokio::test]
async fn test_filter_stream_in_literals() {
    let table = setup_table_with_users().await;
    let refs = new_map();
    let interner = table.interner().get().await.unwrap();
    let ctx = FilterContext::new(interner, &refs);
    let scope = rows_scope(&table).await;

    let filter = in_(&*scope, "status", ["active", "inactive"]).unwrap();
    let results = collect_filter_stream(table.filter_stream(100, &filter, &ctx).await.unwrap())
        .await
        .unwrap();

    // Alice(active), Bob(active), Carol(inactive), Dave(active) — Eve(deleted) excluded
    assert_eq!(results.len(), 4);
    let names = extract_names(&table, &results).await;
    assert_eq!(names, vec!["Alice", "Bob", "Carol", "Dave"]);
}

#[tokio::test]
async fn test_filter_stream_not_in_literals() {
    let table = setup_table_with_users().await;
    let refs = new_map();
    let interner = table.interner().get().await.unwrap();
    let ctx = FilterContext::new(interner, &refs);
    let scope = rows_scope(&table).await;

    let filter = not_in(&*scope, "status", ["deleted", "inactive"]).unwrap();
    let results = collect_filter_stream(table.filter_stream(100, &filter, &ctx).await.unwrap())
        .await
        .unwrap();

    // Alice(active), Bob(active), Dave(active)
    assert_eq!(results.len(), 3);
    let names = extract_names(&table, &results).await;
    assert_eq!(names, vec!["Alice", "Bob", "Dave"]);
}

// ============================================================================
// In with QueryRef column selector [].field
// ============================================================================

#[tokio::test]
async fn test_filter_stream_in_query_ref_column() {
    let table = setup_table_with_users().await;

    // "whitelist" query returned [{status: "active"}, {status: "inactive"}]
    let mut refs = new_map();
    refs.insert(
        0,
        QueryResult::records_only(vec![
            QueryRecord::Direct(mpack!({"status": "active"})),
            QueryRecord::Direct(mpack!({"status": "inactive"})),
        ]),
    );

    let interner = table.interner().get().await.unwrap();
    let ctx = FilterContext::new(interner, &refs);
    let scope = rows_scope(&table).await;

    // status IN @whitelist[].status
    let filter = in_(
        &*scope,
        "status",
        [qref(
            0,
            &*scope,
            [NavStepInput::All, NavStepInput::Key("status".into())],
        )
        .unwrap()],
    )
    .unwrap();
    let results = collect_filter_stream(table.filter_stream(100, &filter, &ctx).await.unwrap())
        .await
        .unwrap();

    // active: Alice, Bob, Dave; inactive: Carol; deleted Eve excluded
    assert_eq!(results.len(), 4);
    let names = extract_names(&table, &results).await;
    assert_eq!(names, vec!["Alice", "Bob", "Carol", "Dave"]);
}

#[tokio::test]
async fn test_filter_stream_not_in_query_ref_column() {
    let table = setup_table_with_users().await;

    // "exclude_scores" query returned scores to exclude
    let mut refs = new_map();
    refs.insert(
        0,
        QueryResult::records_only(vec![
            QueryRecord::Direct(mpack!({"val": 45})),
            QueryRecord::Direct(mpack!({"val": 70})),
        ]),
    );

    let interner = table.interner().get().await.unwrap();
    let ctx = FilterContext::new(interner, &refs);
    let scope = rows_scope(&table).await;

    // score NOT IN @exclude_scores[].val
    let filter = not_in(
        &*scope,
        "score",
        [qref(
            0,
            &*scope,
            [NavStepInput::All, NavStepInput::Key("val".into())],
        )
        .unwrap()],
    )
    .unwrap();
    let results = collect_filter_stream(table.filter_stream(100, &filter, &ctx).await.unwrap())
        .await
        .unwrap();

    // Excluded: Dave(45), Eve(70). Remaining: Alice(95), Bob(60), Carol(80)
    assert_eq!(results.len(), 3);
    let names = extract_names(&table, &results).await;
    assert_eq!(names, vec!["Alice", "Bob", "Carol"]);
}

// ============================================================================
// In with QueryRef column + nested logic
// ============================================================================

#[tokio::test]
async fn test_filter_stream_in_query_ref_nested_and() {
    let table = setup_table_with_users().await;

    // "allowed_statuses" -> [{s: "active"}, {s: "inactive"}]
    // "min_scores" -> [{threshold: 60}]
    let mut refs = new_map();
    refs.insert(
        0,
        QueryResult::records_only(vec![
            QueryRecord::Direct(mpack!({"s": "active"})),
            QueryRecord::Direct(mpack!({"s": "inactive"})),
        ]),
    );
    refs.insert(
        1,
        QueryResult::records_only(vec![QueryRecord::Direct(mpack!({"threshold": 60}))]),
    );

    let interner = table.interner().get().await.unwrap();
    let ctx = FilterContext::new(interner, &refs);
    let scope = rows_scope(&table).await;

    // AND [
    //   status IN @allowed_statuses[].s,
    //   score >= @min_scores[0].threshold
    // ]
    let filter = and([
        in_(
            &*scope,
            "status",
            [qref(
                0,
                &*scope,
                [NavStepInput::All, NavStepInput::Key("s".into())],
            )
            .unwrap()],
        )
        .unwrap(),
        gte(
            &*scope,
            "score",
            qref(
                1,
                &*scope,
                [
                    NavStepInput::Index(0),
                    NavStepInput::Key("threshold".into()),
                ],
            )
            .unwrap(),
        )
        .unwrap(),
    ]);
    let results = collect_filter_stream(table.filter_stream(100, &filter, &ctx).await.unwrap())
        .await
        .unwrap();

    // status in [active, inactive]: Alice(95), Bob(60), Carol(80), Dave(45)
    // score >= 60: Alice(95), Bob(60), Carol(80)
    assert_eq!(results.len(), 3);
    let names = extract_names(&table, &results).await;
    assert_eq!(names, vec!["Alice", "Bob", "Carol"]);
}

#[tokio::test]
async fn test_filter_stream_not_in_query_ref_with_or() {
    let table = setup_table_with_users().await;

    // "blacklist" -> [{n: "Dave"}, {n: "Eve"}]
    let mut refs = new_map();
    refs.insert(
        0,
        QueryResult::records_only(vec![
            QueryRecord::Direct(mpack!({"n": "Dave"})),
            QueryRecord::Direct(mpack!({"n": "Eve"})),
        ]),
    );

    let interner = table.interner().get().await.unwrap();
    let ctx = FilterContext::new(interner, &refs);
    let scope = rows_scope(&table).await;

    // OR [
    //   name NOT IN @blacklist[].n,      -- excludes Dave and Eve
    //   score > 90                        -- only Alice(95)
    // ]
    // NOT IN branch: Alice, Bob, Carol
    // score > 90 branch: Alice
    // Union: Alice, Bob, Carol
    let filter = or([
        not_in(
            &*scope,
            "name",
            [qref(
                0,
                &*scope,
                [NavStepInput::All, NavStepInput::Key("n".into())],
            )
            .unwrap()],
        )
        .unwrap(),
        gt(&*scope, "score", 90).unwrap(),
    ]);
    let results = collect_filter_stream(table.filter_stream(100, &filter, &ctx).await.unwrap())
        .await
        .unwrap();

    assert_eq!(results.len(), 3);
    let names = extract_names(&table, &results).await;
    assert_eq!(names, vec!["Alice", "Bob", "Carol"]);
}
