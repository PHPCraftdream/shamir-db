//! B14 regressions: execution-local SELECT references and parameters.

use std::rc::Rc;

use shamir_query_builder::batch::Batch;
use shamir_query_builder::dict::{DictError, FieldResolver};
use shamir_query_builder::val::NavStepInput;
use shamir_query_builder::{select, val, write, Query};
use shamir_query_types::batch::{BatchLimits, BatchPlanner};
use shamir_query_types::read::query_result::{QueryResultValue, QueryResultValueKind};
use shamir_query_types::read::{FieldId, OpSlot};
use shamir_storage::error::{DbError, DbResult};
use shamir_types::access::Actor;
use shamir_types::types::value::QueryValue;

use crate::db_instance::db_instance::DbInstance;
use crate::query::batch::{execute_batch_unchecked, BatchResolver, TableResolver};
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
fn colf(name: &str) -> shamir_query_types::filter::FilterValue {
    val::col(scope().as_ref(), name).expect("field must resolve")
}

/// Op-slot reference to row 0's field, resolved through the scope
/// (the textual `"[0].m"` form's numeric-slot equivalent).
fn qref_row0_field(op: u64, field: &str) -> shamir_query_types::filter::FilterValue {
    val::qref(
        op,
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

/// Red before B14: SELECT contributes no DAG edge and evaluates with empty
/// refs. SelectExpr cannot represent a QueryRef, so use the builder's
/// FilterValue arithmetic tree inside a scalar SELECT slot.
#[tokio::test]
async fn select_arithmetic_ref_is_staged_and_resolved() {
    let resolver = setup().await;
    let mut batch = Batch::new();
    // Deliberately insert the consumer first: incidental insertion order
    // cannot hide a missing dependency. q2 is declared first (slot 0) and
    // references q1, which lands in slot 1 of this fresh batch.
    let q2 = batch
        .try_query(
            "q2",
            q("rows").select([select::func(
                "total",
                "math/max",
                [val::add(colf("v"), qref_row0_field(1, "m"))],
                0,
            )]),
        )
        .unwrap();
    let q1 = batch
        .try_query(
            "q1",
            q("rows").select([select::field(&TestDict, "m").unwrap()]),
        )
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
    let response = execute_batch_unchecked(&request, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();
    assert_eq!(response.results[&OpSlot(q2.slot())].records.len(), 1);
    assert_eq!(
        response.results[&OpSlot(q2.slot())].records[0].get_value_i64("total"),
        Some(10)
    );
}

#[tokio::test]
async fn repeated_batch_select_query_ref_uses_current_execution() {
    let resolver = setup().await;
    for (field, expected) in [("m", 7), ("v", 3)] {
        let mut batch = Batch::new();
        let q2 = batch
            .try_query(
                "q2",
                q("rows").select([select::func(
                    "tag",
                    "math/max",
                    [val::qref(
                        1,
                        scope().as_ref(),
                        [NavStepInput::Index(0), NavStepInput::Key("value".to_string())],
                    )
                    .unwrap()],
                    0,
                )]),
            )
            .unwrap();
        let q1 = batch
            .try_query(
                "q1",
                q("rows").select([select::field_as(&TestDict, field, 0).unwrap()]),
            )
            .unwrap();
        assert_eq!(q1.slot(), 1, "q1 must occupy the slot the q2 ref targets");
        let response =
            execute_batch_unchecked(&batch.build(), &resolver, None, None, Actor::System, "test")
                .await
                .unwrap();
        assert_eq!(response.results[&OpSlot(q1.slot())].records.len(), 1);
        assert_eq!(
            response.results[&OpSlot(q1.slot())].records[0].get_value_i64("value"),
            Some(expected)
        );
        assert_eq!(response.results[&OpSlot(q2.slot())].records.len(), 1);
        assert_eq!(
            response.results[&OpSlot(q2.slot())].records[0].get_value_i64("tag"),
            Some(expected)
        );
    }
}

/// Red before B14: both tags were Null. Exact per-iteration outputs also
/// catch a projection/parameter snapshot reused from the first iteration.
#[tokio::test]
async fn foreach_select_params_are_fresh_per_iteration() {
    let resolver = setup().await;
    let mut body = Batch::new();
    let tagged = body
        .try_query(
            "tagged",
            q("rows").select([select::func("tag", "math/max", [val::param(0)], 0)]),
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
    for (iteration, expected) in iterations.iter().zip([1, 2]) {
        let result = iteration
            .get(&OpSlot(tagged.slot()))
            .expect("each iteration must carry the body op's result");
        assert_eq!(result.records.len(), 1);
        let tag = result.records[0]
            .get_value_owned("tag")
            .expect("projected row must carry the tag");
        assert_eq!(tag, QueryValue::Int(expected));
    }
}

/// Red before B14: the function slot in aggregate.rs emitted Null even
/// though q1 had completed. Also exercises GROUP BY's context forwarding.
#[tokio::test]
async fn aggregate_select_function_argument_resolves_query_ref() {
    let resolver = setup().await;
    for grouped in [false, true] {
        let mut batch = Batch::new();
        let mut query = q("rows").select([
            select::count_all(0),
            select::func("tag", "math/max", [qref_row0_field(1, "m")], 1),
        ]);
        if grouped {
            query = query.group_by("v");
        }
        let q2 = batch.try_query("q2", query).unwrap();
        let q1 = batch
            .try_query(
                "q1",
                q("rows").select([select::field(&TestDict, "m").unwrap()]),
            )
            .unwrap();
        assert_eq!(q1.slot(), 1, "q1 must occupy the slot the q2 ref targets");
        let response =
            execute_batch_unchecked(&batch.build(), &resolver, None, None, Actor::System, "test")
                .await
                .unwrap();
        assert_eq!(response.results[&OpSlot(q2.slot())].records.len(), 1);
        let record = &response.results[&OpSlot(q2.slot())].records[0];
        assert_eq!(record.get_value_i64("count"), Some(1));
        assert_eq!(record.get_value_i64("tag"), Some(7));
    }
}

/// Dependency extraction includes AggregateFn parameters even though the
/// current aggregate validator still requires literal parameters.
#[test]
fn aggregate_parameters_contribute_select_dependencies() {
    let mut batch = Batch::new();
    let q2 = batch
        .try_query(
            "q2",
            q("rows").select([select::agg_fn_with_args(
                &TestDict,
                "percentile",
                "v",
                0,
                [qref_row0_field(1, "m")],
            )
            .unwrap()]),
        )
        .unwrap();
    let q1 = batch
        .try_query(
            "q1",
            q("rows").select([select::field(&TestDict, "m").unwrap()]),
        )
        .unwrap();
    assert_eq!(q1.slot(), 1, "q1 must occupy the slot the q2 ref targets");
    let request = batch.build();
    let plan = BatchPlanner::plan(&request.queries, &BatchLimits::default()).unwrap();
    assert!(plan.dependencies[&OpSlot(q2.slot())].contains(&OpSlot(q1.slot())));
}
