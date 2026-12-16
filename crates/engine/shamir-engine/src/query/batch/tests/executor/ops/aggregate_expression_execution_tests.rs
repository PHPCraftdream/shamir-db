//! B14-3: per-row aggregate expressions in real batch executions.

use std::rc::Rc;

use shamir_query_builder::batch::Batch;
use shamir_query_builder::dict::{DictError, FieldResolver};
use shamir_query_builder::val::NavStepInput;
use shamir_query_builder::{select, val, write, Query};
use shamir_query_types::batch::{BatchLimits, BatchPlanner};
use shamir_query_types::filter::FilterValue;
use shamir_query_types::read::query_result::{QueryResultValue, QueryResultValueKind};
use shamir_query_types::read::{FieldId, OpSlot, PlanType, SelectItem};
use shamir_storage::error::{DbError, DbResult};
use shamir_types::access::Actor;
use shamir_types::types::common::new_map;
use shamir_types::types::value::QueryValue;

use crate::db_instance::db_instance::DbInstance;
use crate::query::batch::{execute_batch_unchecked, BatchResolver, TableResolver};
use crate::query::filter::eval_context::FilterContext;
use crate::query::TableRef;
use crate::repo::repo_types::BoxRepoFactory;
use crate::repo::RepoConfig;
use crate::table::{TableConfig, TableManager};

// ── field-id dictionary scope ───────────────────────────────────────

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

fn scope() -> Rc<dyn FieldResolver> {
    Rc::new(TestDict)
}

/// A fresh query bound to the test dictionary scope.
fn q(table: &str) -> Query {
    Query::from(table).with_scope(scope())
}

/// Column reference resolved through the test dictionary scope.
fn colf(name: &str) -> FilterValue {
    val::col(scope().as_ref(), name).expect("field must resolve")
}

/// Op-slot reference to row 0's field, resolved through the scope
/// (the textual `"[0].m"` form's numeric-slot equivalent).
fn qref_row0_field(slot: u64, field: &str) -> FilterValue {
    val::qref(
        slot,
        scope().as_ref(),
        [
            NavStepInput::Index(0),
            NavStepInput::Key(field.to_string()),
        ],
    )
    .expect("field must resolve")
}

struct Resolver {
    db: DbInstance,
}

#[async_trait::async_trait]
impl TableResolver for Resolver {
    async fn resolve(&self, table_ref: &TableRef) -> DbResult<TableManager> {
        self.db.get_table("default", &table_ref.table).await
    }
}

#[async_trait::async_trait]
impl BatchResolver for Resolver {
    async fn resolve_repo(&self, _repo_name: &str) -> DbResult<crate::tx::RepoCore> {
        self.db
            .get_repo("default")
            .map(|repo| repo.core.clone())
            .ok_or_else(|| DbError::NotFound("default repo".into()))
    }
}

async fn setup() -> Resolver {
    let db = DbInstance::with_repos(vec![RepoConfig {
        name: "default".into(),
        factory: BoxRepoFactory::in_memory(),
        tables: vec![TableConfig::new("rows")],
    }])
    .await
    .unwrap();
    let resolver = Resolver { db };
    let mut seed = Batch::new();
    seed.insert(
        "seed",
        write::insert("rows")
            .row(
                write::doc()
                    .set("v", 3)
                    .unwrap()
                    .set("m", 7)
                    .unwrap(),
            )
            .build(&TestDict)
            .unwrap(),
    );
    execute_batch_unchecked(&seed.build(), &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();
    resolver
}

/// Consumer-first insertion must still stage both expression aggregate paths
/// after q1. Before the fix the per-row input is ignored (All is not numeric).
#[tokio::test]
async fn sum_input_query_ref_is_ordered_and_resolved_grouped_and_ungrouped() {
    let resolver = setup().await;
    for grouped in [false, true] {
        let mut batch = Batch::new();
        // q2 is declared first (slot 0) and references q1, which lands in
        // slot 1 of this fresh batch — slots are assigned in declaration
        // order, so the consumer can name its producer before registration.
        let mut query = q("rows").select([select::sum_of(
            val::mul(colf("v"), qref_row0_field(1, "m")),
            0,
        )]);
        if grouped {
            query = query.group_by("v");
        }
        let q2 = batch.try_query("q2", query).unwrap();
        let q1 = batch
            .try_query("q1", q("rows").select([select::field(&TestDict, "m").unwrap()]))
            .unwrap();
        assert_eq!(q1.slot(), 1, "q1 must occupy the slot the q2 ref targets");
        let request = batch.build();
        let plan = BatchPlanner::plan(&request.queries, &BatchLimits::default()).unwrap();
        let stage = |slot: OpSlot| {
            plan.stages
                .iter()
                .position(|stage| stage.contains(&slot))
                .unwrap()
        };
        assert!(stage(OpSlot(q2.slot())) > stage(OpSlot(q1.slot())));
        let response =
            execute_batch_unchecked(&request, &resolver, None, None, Actor::System, "test")
                .await
                .unwrap();
        assert_eq!(response.results[&OpSlot(q2.slot())].records.len(), 1);
        assert_eq!(
            response.results[&OpSlot(q2.slot())].records[0].get_value_i64("sum"),
            Some(21),
        );
    }
}

/// Interleaved rows accumulate independently in each group, irrespective of
/// scan order. Before the fix expression SUMs used All and returned zero.
#[tokio::test]
async fn grouped_expression_sums_accumulate_multiple_rows_without_group_leakage() {
    let resolver = setup().await;
    let mut batch = Batch::new();
    batch.insert(
        "seed_groups",
        write::insert("rows")
            .rows([
                write::doc()
                    .set("g", "a")
                    .unwrap()
                    .set("v", 2)
                    .unwrap()
                    .set("m", 3)
                    .unwrap(),
                write::doc()
                    .set("g", "b")
                    .unwrap()
                    .set("v", 5)
                    .unwrap()
                    .set("m", 2)
                    .unwrap(),
                write::doc()
                    .set("g", "a")
                    .unwrap()
                    .set("v", 4)
                    .unwrap()
                    .set("m", 3)
                    .unwrap(),
                write::doc()
                    .set("g", "b")
                    .unwrap()
                    .set("v", 7)
                    .unwrap()
                    .set("m", 2)
                    .unwrap(),
            ])
            .build(&TestDict)
            .unwrap(),
    );
    execute_batch_unchecked(&batch.build(), &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    let mut read = Batch::new();
    let totals = read
        .try_query(
            "totals",
            q("rows")
                .select([
                    select::field(&TestDict, "g").unwrap(),
                    select::sum_of(val::mul(colf("v"), colf("m")), 0),
                    select::count_of(colf("g"), 0),
                ])
                .group_by("g"),
        )
        .unwrap();
    let response =
        execute_batch_unchecked(&read.build(), &resolver, None, None, Actor::System, "test")
            .await
            .unwrap();
    let records = &response.results[&OpSlot(totals.slot())].records;
    // setup's original row is the NULL-key group; neither named group may absorb it.
    assert_eq!(records.len(), 3);
    for (group, total, count) in [
        (QueryValue::Str("a".into()), 18, 2),
        (QueryValue::Str("b".into()), 24, 2),
        (QueryValue::Null, 21, 0),
    ] {
        let matching = records
            .iter()
            .filter(|record| record.get_value_owned("g") == Some(group.clone()))
            .collect::<Vec<_>>();
        assert_eq!(matching.len(), 1);
        assert_eq!(matching[0].get_value_i64("sum"), Some(total));
        assert_eq!(matching[0].get_value_i64("count"), Some(count));
    }
}

/// Reusing the body's query must not reuse the first iteration's bindings.
/// Small integer arithmetic and these averages are exactly representable.
#[tokio::test]
async fn foreach_avg_input_uses_current_multiplier() {
    let resolver = setup().await;
    let mut body = Batch::new();
    let mean = body
        .try_query(
            "mean",
            q("rows").select([select::avg_of(val::mul(colf("v"), val::param(0)), 0)]),
        )
        .unwrap();
    let mut outer = Batch::new();
    let loop_op = outer.for_each("loop", vec![val::lit(1), val::lit(2)], 0, body.build());
    let response =
        execute_batch_unchecked(&outer.build(), &resolver, None, None, Actor::System, "test")
            .await
            .unwrap();
    let value = response.results[&OpSlot(loop_op.slot())]
        .value
        .clone()
        .expect("loop op must carry a result value");
    let QueryResultValue::Loop(iterations) = value
        .resolve(QueryResultValueKind::Loop)
        .expect("loop value kind")
    else {
        panic!("expected iteration list");
    };
    assert_eq!(iterations.len(), 2);
    for (iteration, expected) in iterations
        .iter()
        .zip([QueryValue::F64(3.0), QueryValue::F64(6.0)])
    {
        let mean_result = iteration
            .get(&OpSlot(mean.slot()))
            .expect("each iteration must carry the body op's result");
        assert_eq!(mean_result.records.len(), 1);
        let average = mean_result.records[0]
            .get_value_owned("avg")
            .expect("aggregate row must carry the average");
        assert_eq!(average, expected, "per-iteration average must be exact");
    }
}

/// Factory fraction is not an extra per-row operand. Input and configuration
/// bind separately, and the exact one-row percentile is the transformed value.
#[tokio::test]
async fn funclib_input_is_separate_from_factory_args() {
    let resolver = setup().await;
    let mut batch = Batch::new();
    let q2 = batch
        .try_query(
            "q2",
            q("rows").select([select::agg_fn_with_args_of(
                "percentile",
                val::mul(colf("v"), qref_row0_field(1, "m")),
                0,
                [val::lit(0.5)],
            )]),
        )
        .unwrap();
    let q1 = batch
        .try_query("q1", q("rows").select([select::field(&TestDict, "m").unwrap()]))
        .unwrap();
    assert_eq!(q1.slot(), 1, "q1 must occupy the slot the q2 ref targets");
    let response =
        execute_batch_unchecked(&batch.build(), &resolver, None, None, Actor::System, "test")
            .await
            .unwrap();
    assert_eq!(response.results[&OpSlot(q2.slot())].records.len(), 1);
    assert_eq!(
        response.results[&OpSlot(q2.slot())].records[0].get_value_owned("percentile"),
        Some(QueryValue::Int(21)),
    );
}

/// A populated sorted index is eligible for field MIN/MAX, but an explicit
/// input must override that field in both execution and EXPLAIN. Hand oracle:
/// v = [3, 8, 5], -2 * v = [-6, -16, -10], so MIN = -16 and MAX = -6.
/// Without the four input guards execution returns 3/8 and EXPLAIN advertises
/// MinMaxIndex. The field-only controls ensure the shortcut is really eligible.
#[tokio::test]
async fn min_max_expression_overrides_indexed_field_and_explain_shortcut() {
    let resolver = setup().await;
    let mut seed = Batch::new();
    seed.insert(
        "more_rows",
        write::insert("rows")
            .rows([
                write::doc().set("v", 8).unwrap(),
                write::doc().set("v", 5).unwrap(),
            ])
            .build(&TestDict)
            .unwrap(),
    );
    execute_batch_unchecked(&seed.build(), &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();
    let table = resolver.db.get_table("default", "rows").await.unwrap();
    table.create_sorted_index("by_v", &["v"]).await.unwrap();
    let interner = table.interner().get().await.unwrap();
    let refs = new_map();
    let ctx = FilterContext::new(interner, &refs);

    for (mut item, label, field_extreme, expression_extreme) in [
        (select::min(&TestDict, "v", 0).unwrap(), "min_v", 3, -16),
        (select::max(&TestDict, "v", 0).unwrap(), "max_v", 8, -6),
    ] {
        let field_query = q("rows").select([item.clone()]).build().unwrap();
        let field_result = table.read(&field_query, &ctx).await.unwrap();
        assert_eq!(field_result.records.len(), 1);
        assert_eq!(
            field_result.records[0].get_value_i64(label),
            Some(field_extreme),
        );
        let field_explain = q("rows").select([item.clone()]).explain().build().unwrap();
        let field_plan = table.read(&field_explain, &ctx).await.unwrap();
        assert_eq!(
            field_plan.explain.as_ref().unwrap().plan_type,
            PlanType::MinMaxIndex,
        );

        let SelectItem::Aggregate { input, .. } = &mut item else {
            panic!("field aggregate builder must return Aggregate");
        };
        *input = Some(val::mul(colf("v"), val::lit(-2)));
        let expression_query = q("rows").select([item.clone()]).build().unwrap();
        let result = table.read(&expression_query, &ctx).await.unwrap();
        assert_eq!(result.records.len(), 1);
        assert_eq!(
            result.records[0].get_value_i64(label),
            Some(expression_extreme),
        );
        let expression_explain = q("rows").select([item]).explain().build().unwrap();
        let explained = table.read(&expression_explain, &ctx).await.unwrap();
        assert!(explained.records.is_empty());
        let plan = explained.explain.as_ref().unwrap();
        assert_eq!(plan.plan_type, PlanType::FullScan);
        assert!(plan.index_used.is_none());
    }
}
