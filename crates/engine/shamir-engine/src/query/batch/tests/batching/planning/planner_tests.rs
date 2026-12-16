//! Tests for BatchPlanner using query builder.
//!
//! All tests use the Batch builder to construct BatchRequests.

use shamir_query_builder::batch::Batch;
use shamir_query_builder::query::Query;
use shamir_query_builder::write::doc;

use std::rc::Rc;

use shamir_query_builder::dict::{FieldResolver, LocalFieldDictionary};
use shamir_query_builder::val::{qref_all, NavStepInput};
use shamir_query_builder::{ddl, filter, write};
use shamir_query_types::batch::EdgeKind;
use shamir_query_types::read::{FieldId, OpSlot};

/// Test dictionary: every field spelling used in this file, with fixed ids.
/// Planning tests never execute, so ids need only be nonzero and consistent.
fn scope() -> Rc<dyn FieldResolver> {
    let mut dict = LocalFieldDictionary::new();
    for (i, name) in [
        "name",
        "email",
        "status",
        "user_id",
        "product_id",
        "id",
        "quantity",
        "x",
        "y",
        "order_count",
        "admin_id",
        "product",
    ]
    .iter()
    .enumerate()
    {
        dict.touch(name, FieldId::new(i as u64 + 1).unwrap())
            .unwrap();
    }
    Rc::new(dict)
}
use crate::query::batch::{BatchError, BatchLimits, BatchPlanner, BatchRequest};

#[test]
fn test_plan_empty() {
    let mut b = Batch::new();
    b.id(1);
    let request = b.build();
    let plan = BatchPlanner::plan(&request.queries, &BatchLimits::default()).unwrap();

    assert_eq!(plan.stages.len(), 0);
    assert_eq!(plan.aliases.len(), 0);
}

#[test]
fn test_plan_single_query() {
    let mut b = Batch::new();
    b.id(1);
    b.try_query("users", Query::from("users").with_scope(scope()))
        .unwrap();
    let request = b.build();
    let plan = BatchPlanner::plan(&request.queries, &BatchLimits::default()).unwrap();

    assert_eq!(plan.stages.len(), 1);
    assert_eq!(plan.stages[0], vec![OpSlot(0)]);
    assert_eq!(plan.aliases, vec![OpSlot(0)]);
}

#[test]
fn test_plan_parallel_queries() {
    let mut b = Batch::new();
    b.id(1);
    b.try_query("users", Query::from("users").with_scope(scope()))
        .unwrap();
    b.try_query("products", Query::from("products").with_scope(scope()))
        .unwrap();
    b.try_query("orders", Query::from("orders").with_scope(scope()))
        .unwrap();
    let request = b.build();
    let plan = BatchPlanner::plan(&request.queries, &BatchLimits::default()).unwrap();

    assert_eq!(plan.stages.len(), 1);
    assert_eq!(plan.stages[0].len(), 3);

    assert!(plan.dependencies[&OpSlot(0)].is_empty());
    assert!(plan.dependencies[&OpSlot(1)].is_empty());
    assert!(plan.dependencies[&OpSlot(2)].is_empty());
}

#[test]
fn test_plan_sequential_dependencies() {
    let mut b = Batch::new();
    b.id(1);
    let users = b
        .try_query("users", Query::from("users").with_scope(scope()))
        .unwrap();
    b.try_query(
        "orders",
        Query::from("orders")
            .with_scope(scope())
            .where_eq("user_id", users.all()),
    )
    .unwrap();
    let request = b.build();
    let plan = BatchPlanner::plan(&request.queries, &BatchLimits::default()).unwrap();

    assert_eq!(plan.stages.len(), 2);
    assert_eq!(plan.stages[0], vec![OpSlot(0)]);
    assert_eq!(plan.stages[1], vec![OpSlot(1)]);

    assert!(plan.dependencies[&OpSlot(0)].is_empty());
    assert!(plan.dependencies[&OpSlot(1)].contains(&OpSlot(0)));
}

#[test]
fn test_plan_complex_dependencies() {
    let mut b = Batch::new();
    b.id(1);
    let users = b
        .try_query("users", Query::from("users").with_scope(scope()))
        .unwrap();
    let products = b
        .try_query("products", Query::from("products").with_scope(scope()))
        .unwrap();
    let orders = b
        .try_query(
            "orders",
            Query::from("orders")
                .with_scope(scope())
                .where_eq("user_id", users.all())
                .where_eq("product_id", products.all()),
        )
        .unwrap();
    b.try_query(
        "stats",
        Query::from("stats")
            .with_scope(scope())
            .where_eq("order_count", orders.all()),
    )
    .unwrap();
    let request = b.build();
    let plan = BatchPlanner::plan(&request.queries, &BatchLimits::default()).unwrap();

    assert_eq!(plan.stages.len(), 3);

    assert_eq!(plan.stages[0].len(), 2);
    assert!(plan.stages[0].contains(&OpSlot(0)));
    assert!(plan.stages[0].contains(&OpSlot(1)));

    assert_eq!(plan.stages[1], vec![OpSlot(2)]);
    assert_eq!(plan.stages[2], vec![OpSlot(3)]);
}

#[test]
fn test_plan_unknown_alias() {
    let mut b = Batch::new();
    b.id(1);
    b.try_query(
        "orders",
        Query::from("orders")
            .with_scope(scope())
            .where_eq("user_id", qref_all(99)),
    )
    .unwrap();
    let request = b.build();
    let err = BatchPlanner::plan(&request.queries, &BatchLimits::default()).unwrap_err();
    assert!(matches!(
        err,
        BatchError::UnknownAlias { alias, .. } if alias == OpSlot(99)
    ));
}

#[test]
fn test_plan_too_many_queries() {
    let mut b = Batch::new();
    b.id(1);
    for i in 0..60 {
        b.try_query(format!("q{}", i), Query::from("table").with_scope(scope()))
            .unwrap();
    }
    let request = b.build();
    let err = BatchPlanner::plan(&request.queries, &BatchLimits::default()).unwrap_err();
    assert!(matches!(
        err,
        BatchError::TooManyQueries { count: 60, max: 50 }
    ));
}

#[test]
fn test_plan_custom_limits() {
    let mut b = Batch::new();
    b.id(1);
    b.try_query("a", Query::from("t").with_scope(scope()))
        .unwrap();
    b.try_query("b", Query::from("t").with_scope(scope()))
        .unwrap();
    b.try_query("c", Query::from("t").with_scope(scope()))
        .unwrap();
    b.try_query("d", Query::from("t").with_scope(scope()))
        .unwrap();
    b.limits(BatchLimits {
        max_queries: 3,
        max_dependency_depth: 10,
        max_execution_time_secs: 30,
        max_result_size: 10_000_000,
        max_nesting_depth: 4,
        max_iterations: 1000,
        ..BatchLimits::default()
    });
    let request = b.build();
    let err = BatchPlanner::plan(&request.queries, &request.limits).unwrap_err();
    assert!(matches!(
        err,
        BatchError::TooManyQueries { count: 4, max: 3 }
    ));
}

#[test]
fn test_plan_circular_dependency() {
    let mut b = Batch::new();
    b.id(1);
    // Circular: a -> c -> b -> a. Must use raw qref since Handle can't
    // express forward references to not-yet-registered aliases.
    b.try_query(
        "a",
        Query::from("a")
            .with_scope(scope())
            .where_eq("x", qref_all(2)),
    )
    .unwrap();
    b.try_query(
        "b",
        Query::from("b")
            .with_scope(scope())
            .where_eq("x", qref_all(0)),
    )
    .unwrap();
    b.try_query(
        "c",
        Query::from("c")
            .with_scope(scope())
            .where_eq("x", qref_all(1)),
    )
    .unwrap();
    let request = b.build();
    let err = BatchPlanner::plan(&request.queries, &BatchLimits::default()).unwrap_err();
    assert!(matches!(err, BatchError::CircularDependency { .. }));
}

#[test]
fn test_plan_self_dependency() {
    let mut b = Batch::new();
    b.id(1);
    b.try_query(
        "self_ref",
        Query::from("t")
            .with_scope(scope())
            .where_eq("x", qref_all(0)),
    )
    .unwrap();
    let request = b.build();
    let err = BatchPlanner::plan(&request.queries, &BatchLimits::default()).unwrap_err();
    assert!(matches!(err, BatchError::CircularDependency { .. }));
}

#[test]
fn test_plan_dependency_depth() {
    let mut b = Batch::new();
    b.id(1);
    b.try_query("q0", Query::from("t").with_scope(scope()))
        .unwrap();
    for i in 1..15 {
        b.try_query(
            format!("q{}", i),
            Query::from("t")
                .with_scope(scope())
                .where_eq("x", qref_all((i - 1) as u64)),
        )
        .unwrap();
    }
    b.limits(BatchLimits {
        max_queries: 50,
        max_dependency_depth: 10,
        max_execution_time_secs: 30,
        max_result_size: 10_000_000,
        max_nesting_depth: 4,
        max_iterations: 1000,
        ..BatchLimits::default()
    });
    let request = b.build();
    let err = BatchPlanner::plan(&request.queries, &request.limits).unwrap_err();
    assert!(matches!(err, BatchError::TooDeep { depth: 14, max: 10 }));
}

#[test]
fn test_plan_mixed_in_filter() {
    let mut b = Batch::new();
    b.id(1);
    let users = b
        .try_query("users", Query::from("users").with_scope(scope()))
        .unwrap();
    b.try_query(
        "orders",
        Query::from("orders")
            .with_scope(scope())
            .where_in("user_id", [users.all(), 42.into()]),
    )
    .unwrap();
    let request = b.build();
    let plan = BatchPlanner::plan(&request.queries, &BatchLimits::default()).unwrap();

    assert_eq!(plan.stages.len(), 2);
    assert_eq!(plan.stages[0], vec![OpSlot(0)]);
    assert_eq!(plan.stages[1], vec![OpSlot(1)]);
}

#[test]
fn test_plan_or_filter() {
    let mut b = Batch::new();
    b.id(1);
    let users = b
        .try_query("users", Query::from("users").with_scope(scope()))
        .unwrap();
    let admins = b
        .try_query("admins", Query::from("admins").with_scope(scope()))
        .unwrap();
    b.try_query(
        "results",
        Query::from("results")
            .with_scope(scope())
            .where_eq("user_id", users.all())
            .or_where_eq("admin_id", admins.all()),
    )
    .unwrap();
    let request = b.build();
    let plan = BatchPlanner::plan(&request.queries, &BatchLimits::default()).unwrap();

    assert_eq!(plan.stages.len(), 2);
    assert_eq!(plan.stages[0].len(), 2);
    assert_eq!(plan.stages[1], vec![OpSlot(1)]);
}

#[test]
fn test_plan_diamond_dependency() {
    let mut b = Batch::new();
    b.id(1);
    let a = b
        .try_query("a", Query::from("t").with_scope(scope()))
        .unwrap();
    let b_h = b
        .try_query(
            "b",
            Query::from("t").with_scope(scope()).where_eq("x", a.all()),
        )
        .unwrap();
    let c_h = b
        .try_query(
            "c",
            Query::from("t").with_scope(scope()).where_eq("x", a.all()),
        )
        .unwrap();
    b.try_query(
        "d",
        Query::from("t")
            .with_scope(scope())
            .where_eq("x", b_h.all())
            .where_eq("y", c_h.all()),
    )
    .unwrap();
    let request = b.build();
    let plan = BatchPlanner::plan(&request.queries, &BatchLimits::default()).unwrap();

    assert_eq!(plan.stages.len(), 3);
    assert_eq!(plan.stages[0], vec![OpSlot(0)]);
    assert_eq!(plan.stages[1].len(), 2);
    assert_eq!(plan.stages[2], vec![OpSlot(3)]);
}

#[test]
fn test_plan_with_query_path() {
    let mut b = Batch::new();
    b.id(1);
    let users = b
        .try_query("users", Query::from("users").with_scope(scope()))
        .unwrap();
    b.try_query(
        "orders",
        Query::from("orders").with_scope(scope()).where_eq(
            "user_id",
            users
                .first()
                .field(&*scope(), [NavStepInput::Key("id".into())])
                .unwrap(),
        ),
    )
    .unwrap();
    let request = b.build();
    let plan = BatchPlanner::plan(&request.queries, &BatchLimits::default()).unwrap();

    assert_eq!(plan.stages.len(), 2);
    assert_eq!(plan.stages[0], vec![OpSlot(0)]);
    assert_eq!(plan.stages[1], vec![OpSlot(1)]);
}

#[test]
fn test_plan_return_flags() {
    let mut b = Batch::new();
    b.id(1);
    b.try_query("users", Query::from("users").with_scope(scope()))
        .unwrap();
    b.try_query_silent("internal", Query::from("internal").with_scope(scope()))
        .unwrap();
    b.return_only(["users"]);
    let request = b.build();
    assert_eq!(request.queries.len(), 2);
    assert!(request.queries.get(&OpSlot(0)).unwrap().return_result);
    assert!(!request.queries.get(&OpSlot(1)).unwrap().return_result);
    assert!(!request.return_all);
    assert_eq!(request.return_only, Some(vec![OpSlot(0)]));
}

#[test]
fn test_plan_transactional_batch() {
    // NOTE: the original test used inline "$query": "users[0].id" syntax
    // (a single string with path embedded). The builder produces the split
    // form {"$query": "@users", "path": "[0].id"} which is semantically
    // identical for the planner. Using the same approach here.
    let mut b = Batch::new();
    b.id(1);
    b.name("user_order_transaction");
    b.transactional();
    let users = b
        .try_query("users", Query::from("users").with_scope(scope()))
        .unwrap();
    b.try_query(
        "orders",
        Query::from("orders").with_scope(scope()).where_eq(
            "user_id",
            users
                .first()
                .field(&*scope(), [NavStepInput::Key("id".into())])
                .unwrap(),
        ),
    )
    .unwrap();
    let request = b.build();
    assert!(request.transactional);
    assert_eq!(request.name, Some("user_order_transaction".to_string()));
}

#[test]
fn test_plan_not_filter() {
    // NOTE: original test used inline "$query": "active_users[0].id" syntax.
    // Builder produces split form with @-prefix — planner handles both.
    let mut b = Batch::new();
    b.id(1);
    let active = b
        .try_query("active_users", Query::from("users").with_scope(scope()))
        .unwrap();
    b.try_query(
        "inactive_users",
        Query::from("users").with_scope(scope()).where_(filter::not(
            filter::eq(
                &*scope(),
                "id",
                active
                    .first()
                    .field(&*scope(), [NavStepInput::Key("id".into())])
                    .unwrap(),
            )
            .unwrap(),
        )),
    )
    .unwrap();
    let request = b.build();
    let plan = BatchPlanner::plan(&request.queries, &BatchLimits::default()).unwrap();

    assert_eq!(plan.stages.len(), 2);
    assert_eq!(plan.stages[0], vec![OpSlot(0)]);
    assert_eq!(plan.stages[1], vec![OpSlot(1)]);
}

// ============================================================================
// WRITE OPERATIONS TESTS
// ============================================================================

#[test]
fn test_plan_insert_operation() {
    let mut b = Batch::new();
    b.id(1);
    b.try_insert(
        "insert_user",
        write::insert("users").row(
            doc()
                .set("name", "Alice")
                .unwrap()
                .set("email", "alice@example.com")
                .unwrap(),
        ),
        &*scope(),
    )
    .unwrap();
    let request = b.build();
    let plan = BatchPlanner::plan(&request.queries, &BatchLimits::default()).unwrap();

    assert_eq!(plan.stages.len(), 1);
    assert_eq!(plan.stages[0], vec![OpSlot(0)]);
    assert!(plan.dependencies[&OpSlot(0)].is_empty());
}

#[test]
fn test_plan_update_operation() {
    // NOTE: original test used inline "$query": "users[0].id". Builder
    // produces split form — semantically identical for planner dep extraction.
    let mut b = Batch::new();
    b.id(1);
    let users = b
        .try_query("users", Query::from("users").with_scope(scope()))
        .unwrap();
    b.try_update(
        "update_orders",
        write::update("orders")
            .where_(
                filter::eq(
                    &*scope(),
                    "user_id",
                    users
                        .first()
                        .field(&*scope(), [NavStepInput::Key("id".into())])
                        .unwrap(),
                )
                .unwrap(),
            )
            .set(doc().set("status", "processed").unwrap()),
    )
    .unwrap();
    let request = b.build();
    let plan = BatchPlanner::plan(&request.queries, &BatchLimits::default()).unwrap();

    assert_eq!(plan.stages.len(), 2);
    assert_eq!(plan.stages[0], vec![OpSlot(0)]);
    assert_eq!(plan.stages[1], vec![OpSlot(1)]);
    assert!(plan.dependencies[&OpSlot(1)].contains(&OpSlot(0)));
}

#[test]
fn test_plan_set_operation() {
    // NOTE: original used inline "$query": "users[0].id" in the key object.
    // The builder uses doc().set("id", handle.first().field(&*scope(), [NavStepInput::Key("id".into())]).unwrap()) which
    // serializes to the same $query ref structure.
    let mut b = Batch::new();
    b.id(1);
    let users = b
        .try_query("users", Query::from("users").with_scope(scope()))
        .unwrap();
    b.try_upsert(
        "set_user",
        write::upsert("users")
            .scoped(scope())
            .key(
                doc()
                    .set(
                        "id",
                        users
                            .first()
                            .field(&*scope(), [NavStepInput::Key("id".into())])
                            .unwrap(),
                    )
                    .unwrap(),
            )
            .value(doc().set("status", "updated").unwrap()),
    )
    .unwrap();
    let request = b.build();
    let plan = BatchPlanner::plan(&request.queries, &BatchLimits::default()).unwrap();

    assert_eq!(plan.stages.len(), 2);
    assert_eq!(plan.stages[0], vec![OpSlot(0)]);
    assert_eq!(plan.stages[1], vec![OpSlot(1)]);
    assert!(plan.dependencies[&OpSlot(1)].contains(&OpSlot(0)));
}

#[test]
fn test_plan_delete_operation() {
    // NOTE: original used inline "$query": "inactive_users[].id" in In values.
    // Builder uses handle.column(&*scope(), [NavStepInput::Key("id".into())]).unwrap() which produces "[].id" path.
    let mut b = Batch::new();
    b.id(1);
    let inactive = b
        .try_query(
            "inactive_users",
            Query::from("users")
                .with_scope(scope())
                .where_eq("status", "inactive"),
        )
        .unwrap();
    b.try_delete(
        "delete_orders",
        write::delete("orders").where_(
            filter::in_(
                &*scope(),
                "user_id",
                [inactive
                    .column(&*scope(), [NavStepInput::Key("id".into())])
                    .unwrap()],
            )
            .unwrap(),
        ),
    )
    .unwrap();
    let request = b.build();
    let plan = BatchPlanner::plan(&request.queries, &BatchLimits::default()).unwrap();

    assert_eq!(plan.stages.len(), 2);
    assert_eq!(plan.stages[0], vec![OpSlot(0)]);
    assert_eq!(plan.stages[1], vec![OpSlot(1)]);
    assert!(plan.dependencies[&OpSlot(1)].contains(&OpSlot(0)));
}

#[test]
fn test_plan_set_with_value_reference() {
    // NOTE: original used inline "$query": "source[0].name" in value object.
    let mut b = Batch::new();
    b.id(1);
    let source = b
        .try_query("source", Query::from("source_table").with_scope(scope()))
        .unwrap();
    b.try_upsert(
        "set_target",
        write::upsert("target_table")
            .scoped(scope())
            .key(doc().set("id", 1).unwrap())
            .value(
                doc()
                    .set(
                        "name",
                        source
                            .first()
                            .field(&*scope(), [NavStepInput::Key("name".into())])
                            .unwrap(),
                    )
                    .unwrap()
                    .set("status", "copied")
                    .unwrap(),
            ),
    )
    .unwrap();
    let request = b.build();
    let plan = BatchPlanner::plan(&request.queries, &BatchLimits::default()).unwrap();

    assert_eq!(plan.stages.len(), 2);
    assert!(plan.dependencies[&OpSlot(1)].contains(&OpSlot(0)));
}

#[test]
fn test_plan_insert_with_value_reference() {
    // NOTE: original used inline "$query": "user[0].id".
    let mut b = Batch::new();
    b.id(1);
    let user = b
        .try_query(
            "user",
            Query::from("users").with_scope(scope()).where_eq("id", 1),
        )
        .unwrap();
    b.try_insert(
        "insert_order",
        write::insert("orders").row(
            doc()
                .set(
                    "user_id",
                    user.first()
                        .field(&*scope(), [NavStepInput::Key("id".into())])
                        .unwrap(),
                )
                .unwrap()
                .set("product", "Widget")
                .unwrap(),
        ),
        &*scope(),
    )
    .unwrap();
    let request = b.build();
    let plan = BatchPlanner::plan(&request.queries, &BatchLimits::default()).unwrap();

    assert_eq!(plan.stages.len(), 2);
    assert_eq!(plan.stages[0], vec![OpSlot(0)]);
    assert_eq!(plan.stages[1], vec![OpSlot(1)]);
}

#[test]
fn test_plan_mixed_read_and_write() {
    let mut b = Batch::new();
    b.id(1);
    b.try_query("users", Query::from("users").with_scope(scope()))
        .unwrap();
    b.try_query("products", Query::from("products").with_scope(scope()))
        .unwrap();
    b.try_insert(
        "insert_order",
        write::insert("orders").row(
            doc()
                .set("user_id", 1)
                .unwrap()
                .set("product_id", 1)
                .unwrap(),
        ),
        &*scope(),
    )
    .unwrap();
    b.try_update(
        "update_inventory",
        write::update("inventory")
            .where_(filter::eq(&*scope(), "product_id", 1).unwrap())
            .set(doc().set("quantity", 0).unwrap()),
    )
    .unwrap();
    let request = b.build();
    let plan = BatchPlanner::plan(&request.queries, &BatchLimits::default()).unwrap();

    assert_eq!(plan.stages.len(), 1);
    assert_eq!(plan.stages[0].len(), 4);
}

#[test]
fn test_plan_update_without_filter() {
    let mut b = Batch::new();
    b.id(1);
    b.try_update(
        "update_all",
        write::update("users").set(doc().set("status", "active").unwrap()),
    )
    .unwrap();
    let request = b.build();
    let plan = BatchPlanner::plan(&request.queries, &BatchLimits::default()).unwrap();

    assert_eq!(plan.stages.len(), 1);
    assert!(plan.dependencies[&OpSlot(0)].is_empty());
}

#[test]
fn test_plan_write_operations_serialization() {
    let mut b = Batch::new();
    b.id(1);
    b.try_insert(
        "insert",
        write::insert("users").row(doc().set("name", "Test").unwrap()),
        &*scope(),
    )
    .unwrap();
    b.try_update(
        "update",
        write::update("users")
            .where_(filter::eq(&*scope(), "name", "Test").unwrap())
            .set(doc().set("name", "Updated").unwrap()),
    )
    .unwrap();
    b.try_upsert(
        "set",
        write::upsert("users")
            .scoped(scope())
            .key(doc().set("id", 1).unwrap())
            .value(doc().set("name", "Set").unwrap()),
    )
    .unwrap();
    b.try_delete(
        "delete",
        write::delete("users").where_(filter::eq(&*scope(), "id", 999).unwrap()),
    )
    .unwrap();
    let request = b.build();
    assert_eq!(request.queries.len(), 4);

    let plan = BatchPlanner::plan(&request.queries, &BatchLimits::default()).unwrap();
    assert_eq!(plan.stages.len(), 1);
    assert_eq!(plan.stages[0].len(), 4);
}

// ============================================================================
// EXPLICIT `after` ORDERING TESTS
// ============================================================================

#[test]
fn test_after_orders_into_later_stage() {
    // B has `after: ["a"]` with no $query refs — should land in a later stage.
    let mut b = Batch::new();
    b.id(1);
    let a = b.create_table("a", ddl::create_table("users").repo("main"));
    let rows = b
        .try_insert(
            "b",
            write::insert("users").row(doc().set("name", "Alice").unwrap()),
            &*scope(),
        )
        .unwrap();
    b.after(&rows, &a);
    let request = b.build();
    let plan = BatchPlanner::plan(&request.queries, &BatchLimits::default()).unwrap();

    assert_eq!(plan.stages.len(), 2);
    assert_eq!(plan.stages[0], vec![OpSlot(0)]);
    assert_eq!(plan.stages[1], vec![OpSlot(1)]);
    assert!(plan.dependencies[&OpSlot(1)].contains(&OpSlot(0)));
}

#[test]
fn test_after_unknown_alias_error() {
    // Planner-validation test: the builder's `after()` takes a Handle, so it
    // cannot construct an `after` naming a slot that isn't registered — which
    // is exactly the invalid input this test must feed the planner.
    // FK1 row 7: `after` entries are numeric op slots; the retired text-slot
    // form is refused at decode, so the invalid input is a numeric slot that
    // no declared op occupies.
    let mut b = Batch::new();
    b.id(1);
    b.try_insert(
        "a",
        write::insert("users").row(doc().set("name", "Alice").unwrap()),
        &*scope(),
    )
    .unwrap();
    let mut request = b.build();
    request
        .queries
        .get_mut(&OpSlot(0))
        .expect("op slot 0 declared")
        .after
        .push(OpSlot(99));
    let err = BatchPlanner::plan(&request.queries, &BatchLimits::default()).unwrap_err();
    assert!(
        matches!(
            &err,
            BatchError::UnknownAlias { alias, .. }
            if alias == OpSlot(99)
        ),
        "expected UnknownAlias for slot 99, got: {:?}",
        err
    );
}

#[test]
fn test_after_circular_dependency() {
    // A mutual `after` (circular) needs forward slot references the
    // Handle-based `after()` cannot express — and that impossibility is the
    // point. This validation test mutates the request entries directly.
    let mut b = Batch::new();
    b.id(1);
    b.create_table("a", ddl::create_table("t1").repo("main"));
    b.create_table("b", ddl::create_table("t2").repo("main"));
    let mut request = b.build();
    request
        .queries
        .get_mut(&OpSlot(0))
        .expect("op slot 0 declared")
        .after
        .push(OpSlot(1));
    request
        .queries
        .get_mut(&OpSlot(1))
        .expect("op slot 1 declared")
        .after
        .push(OpSlot(0));
    let err = BatchPlanner::plan(&request.queries, &BatchLimits::default()).unwrap_err();
    assert!(
        matches!(err, BatchError::CircularDependency { .. }),
        "expected CircularDependency, got: {:?}",
        err
    );
}

#[test]
fn test_after_with_at_prefix_normalizes() {
    // RETIRED with the text grammar: `after: ["@a"]` normalization no longer
    // exists — FK1 row 7 `after` entries are numeric op slots, and the mpack!
    // helper can only emit string-keyed maps, so this positive case now goes
    // through the builder's numeric `after` (slot 0 <- slot 1).
    let mut b = Batch::new();
    b.id(1);
    let a = b.create_table("a", ddl::create_table("users").repo("main"));
    let rows = b
        .try_insert(
            "b",
            write::insert("users").row(doc().set("name", "Bob").unwrap()),
            &*scope(),
        )
        .unwrap();
    b.after(&rows, &a);
    let request = b.build();
    let plan = BatchPlanner::plan(&request.queries, &BatchLimits::default()).unwrap();

    assert_eq!(plan.stages.len(), 2);
    assert_eq!(plan.stages[0], vec![OpSlot(0)]);
    assert_eq!(plan.stages[1], vec![OpSlot(1)]);
    assert!(plan.dependencies[&OpSlot(1)].contains(&OpSlot(0)));
}

// ============================================================================
// EDGE PROVENANCE TESTS (task #628 — Epic01/A)
// ============================================================================

#[test]
fn edge_provenance_pure_after_is_explicit() {
    // b `after` a, with no `$query` ref between them → Explicit only.
    let mut b = Batch::new();
    b.id(1);
    let a = b.create_table("a", ddl::create_table("users").repo("main"));
    let rows = b
        .try_insert(
            "b",
            write::insert("users").row(doc().set("name", "Alice").unwrap()),
            &*scope(),
        )
        .unwrap();
    b.after(&rows, &a);
    let request = b.build();
    let plan = BatchPlanner::plan(&request.queries, &BatchLimits::default()).unwrap();

    let provenance = plan
        .edge_provenance
        .get(&OpSlot(1))
        .expect("b must have provenance entry");
    assert_eq!(provenance.get(&OpSlot(0)), Some(&EdgeKind::Explicit));
}

#[test]
fn edge_provenance_pure_query_ref_is_dataflow() {
    // orders depends on users purely via $query (where_eq) — no `after`.
    let mut b = Batch::new();
    b.id(1);
    let users = b
        .try_query("users", Query::from("users").with_scope(scope()))
        .unwrap();
    b.try_query(
        "orders",
        Query::from("orders")
            .with_scope(scope())
            .where_eq("user_id", users.all()),
    )
    .unwrap();
    let request = b.build();
    let plan = BatchPlanner::plan(&request.queries, &BatchLimits::default()).unwrap();

    let provenance = plan
        .edge_provenance
        .get(&OpSlot(1))
        .expect("orders must have provenance entry");
    assert_eq!(provenance.get(&OpSlot(0)), Some(&EdgeKind::DataFlow));
}

#[test]
fn edge_provenance_after_and_query_ref_on_same_alias_is_both() {
    // orders both `after`s users AND references it via $query — dedup with
    // both flags preserved (EdgeKind::Both), not an error.
    let mut b = Batch::new();
    b.id(1);
    let users = b
        .try_query("users", Query::from("users").with_scope(scope()))
        .unwrap();
    let orders = b
        .try_query(
            "orders",
            Query::from("orders")
                .with_scope(scope())
                .where_eq("user_id", users.all()),
        )
        .unwrap();
    b.after(&orders, &users);
    let request = b.build();
    let plan = BatchPlanner::plan(&request.queries, &BatchLimits::default()).unwrap();

    let provenance = plan
        .edge_provenance
        .get(&OpSlot(1))
        .expect("orders must have provenance entry");
    assert_eq!(provenance.get(&OpSlot(0)), Some(&EdgeKind::Both));
}

#[test]
fn after_with_bracket_path_tail_is_rejected() {
    // FK1 row 7: `after` entries are numeric op slots; the retired text form
    // (including a value-path tail like "users[0].id") is refused at decode,
    // not at planning.
    //
    // The fixture uses raw rmpv values because the `queries` map is keyed by
    // numeric op slots on the wire, and mpack! can only emit string-keyed
    // maps. The `after` entry stays a text string — exactly the retired form.
    let rv = |s: &str| rmpv::Value::String(s.into());
    let raw = rmpv::Value::Map(vec![
        (rv("id"), rmpv::Value::Integer(1.into())),
        (
            rv("queries"),
            rmpv::Value::Map(vec![
                (
                    rmpv::Value::Integer(0.into()),
                    rmpv::Value::Map(vec![(rv("from"), rv("users"))]),
                ),
                (
                    rmpv::Value::Integer(1.into()),
                    rmpv::Value::Map(vec![
                        (rv("insert_into"), rv("users")),
                        (rv("records_idmsgpack"), rmpv::Value::Array(vec![])),
                        (rv("after"), rmpv::Value::Array(vec![rv("users[0].id")])),
                    ]),
                ),
            ]),
        ),
    ]);
    let bytes = rmp_serde::to_vec_named(&raw).unwrap();
    assert!(
        rmp_serde::from_slice::<BatchRequest>(&bytes).is_err(),
        "retired text `after` slot must be refused at decode"
    );
}

#[test]
fn after_with_dot_path_tail_is_rejected() {
    // Same refusal for a dotted path tail: `after` is slot-only ordering.
    let rv = |s: &str| rmpv::Value::String(s.into());
    let raw = rmpv::Value::Map(vec![
        (rv("id"), rmpv::Value::Integer(1.into())),
        (
            rv("queries"),
            rmpv::Value::Map(vec![
                (
                    rmpv::Value::Integer(0.into()),
                    rmpv::Value::Map(vec![(rv("from"), rv("users"))]),
                ),
                (
                    rmpv::Value::Integer(1.into()),
                    rmpv::Value::Map(vec![
                        (rv("insert_into"), rv("users")),
                        (rv("records_idmsgpack"), rmpv::Value::Array(vec![])),
                        (rv("after"), rmpv::Value::Array(vec![rv("users.id")])),
                    ]),
                ),
            ]),
        ),
    ]);
    let bytes = rmp_serde::to_vec_named(&raw).unwrap();
    assert!(
        rmp_serde::from_slice::<BatchRequest>(&bytes).is_err(),
        "retired text `after` slot with dotted path must be refused at decode"
    );
}

// ============================================================================
// Multi-hop mixed chain (task #630 — Epic01/C gap #1)
// ============================================================================
//
// A -> B by pure `$query` (DataFlow), B -> C by pure `after` (Explicit),
// C -> D by BOTH `after` and `$query` on the same alias (Both). Existing
// coverage (edge_provenance_* tests above) only exercises each edge kind in
// isolation between a single pair of aliases; this test walks a >=3-hop
// chain mixing all three kinds end to end, and asserts both the stage
// ordering and the provenance recorded at each hop.

#[test]
fn multi_hop_chain_mixes_dataflow_explicit_and_both_edges() {
    let mut b = Batch::new();
    b.id(1);

    // A -> B: pure $query (DataFlow).
    let a = b
        .try_query("a", Query::from("t").with_scope(scope()))
        .unwrap();
    let b_h = b
        .try_query(
            "b",
            Query::from("t").with_scope(scope()).where_eq("x", a.all()),
        )
        .unwrap();

    // B -> C: pure `after` (Explicit) — C has no $query ref to b at all.
    let c = b
        .try_query("c", Query::from("t").with_scope(scope()))
        .unwrap();
    b.after(&c, &b_h);

    // C -> D: BOTH `after` AND `$query` on the same alias (Both).
    let d = b
        .try_query(
            "d",
            Query::from("t").with_scope(scope()).where_eq("y", c.all()),
        )
        .unwrap();
    b.after(&d, &c);

    let request = b.build();
    let plan = BatchPlanner::plan(&request.queries, &BatchLimits::default()).unwrap();

    // Strict 4-stage chain: a < b < c < d.
    assert_eq!(
        plan.stages.len(),
        4,
        "expected 4 sequential stages: {plan:?}"
    );
    assert_eq!(plan.stages[0], vec![OpSlot(0)]);
    assert_eq!(plan.stages[1], vec![OpSlot(1)]);
    assert_eq!(plan.stages[2], vec![OpSlot(2)]);
    assert_eq!(plan.stages[3], vec![OpSlot(3)]);

    // Provenance per hop.
    assert_eq!(
        plan.edge_provenance
            .get(&OpSlot(1))
            .and_then(|p| p.get(&OpSlot(0))),
        Some(&EdgeKind::DataFlow),
        "a->b must be DataFlow-only"
    );
    assert_eq!(
        plan.edge_provenance
            .get(&OpSlot(2))
            .and_then(|p| p.get(&OpSlot(1))),
        Some(&EdgeKind::Explicit),
        "b->c must be Explicit-only"
    );
    assert_eq!(
        plan.edge_provenance
            .get(&OpSlot(3))
            .and_then(|p| p.get(&OpSlot(2))),
        Some(&EdgeKind::Both),
        "c->d must be Both"
    );
}
