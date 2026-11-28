use std::sync::Arc;
use std::time::Duration;

use tokio::time::Instant;

use crate::subscriptions::core::test_hooks::{ActivationHook, ACTIVATION_HOOK};
use tokio::sync::Notify;

struct ActivationHookRelease(Arc<ActivationHook>);

impl Drop for ActivationHookRelease {
    fn drop(&mut self) {
        self.0.release.notify_one();
        self.0.failing_release.notify_one();
    }
}

use shamir_collections::TMap;
use shamir_connect::server::conn_services::{ConnectionServices, PushRejected, PushSink};
use shamir_db::access::Actor;
use shamir_db::engine::repo::{BoxRepoFactory, RepoConfig};
use shamir_db::engine::table::TableConfig;
use shamir_db::types::common::new_map;
use shamir_db::types::value::QueryValue;
use shamir_db::ShamirDb;
use shamir_query_types::batch::{
    BatchLimits, BatchOp, BatchRequest, BatchResponse, QueryEntry, ResultEncoding,
};
use shamir_query_types::read::QueryResult;
use shamir_query_types::subscribe::{DeliverMode, SubscribeOp, SubscriptionSource};
use shamir_query_types::TableRef;

use crate::subscriptions::SubscriptionRegistry;

struct NoopPush;

impl PushSink for NoopPush {
    fn try_push(&self, _frame: Vec<u8>) -> Result<(), PushRejected> {
        Ok(())
    }
}

#[tokio::test]
async fn activate_subscriptions_injects_sub_id_into_response() {
    let db = Arc::new(ShamirDb::init_memory().await.unwrap());
    // The subscribed repo and table must exist: a bridge whose source is unavailable exits before
    // attaching, and the activation barrier then returns with the slot already released.
    db.create_db("test_db").await.expect("create_db");
    let repo_config =
        RepoConfig::new("main", BoxRepoFactory::in_memory()).add_table(TableConfig::new("users"));
    db.add_repo("test_db", repo_config).await.expect("add_repo");

    let registry = Arc::new(SubscriptionRegistry::new());
    let push: Arc<dyn PushSink> = Arc::new(NoopPush);

    let conn = ConnectionServices {
        conn_id: 1,
        push: Some(push),
        extensions: Some(registry.clone() as Arc<dyn std::any::Any + Send + Sync>),
    };

    let source = SubscriptionSource {
        table: TableRef {
            repo: "main".into(),
            table: "users".into(),
        },
        filter: None,
        events: Default::default(),
    };

    let subscribe_op = SubscribeOp {
        subscribe: vec![source],
        deliver: DeliverMode::Records,
        initial: false,
        from_version: None,
    };

    let mut queries: TMap<String, QueryEntry> = Default::default();
    queries.insert(
        "my_sub".to_string(),
        QueryEntry {
            op: BatchOp::Subscribe(subscribe_op),
            return_result: true,
            after: Vec::new(),
            when: None,
            abort_on_skip: false,
        },
    );

    let batch = BatchRequest {
        id: QueryValue::Int(1),
        name: None,
        transactional: false,
        isolation: None,
        visibility_wait: None,
        durability: None,
        index_visibility: None,
        queries,
        return_all: true,
        return_only: None,
        limits: BatchLimits::default(),
        interner_epochs: Default::default(),
        result_encoding: ResultEncoding::default(),
    };

    let mut response = BatchResponse {
        id: QueryValue::Int(1),
        results: Default::default(),
        execution_plan: vec![],
        edge_provenance: Default::default(),
        execution_time_us: 0,
        transaction: None,
        interner_delta: Default::default(),
    };
    let mut initial_value = new_map();
    initial_value.insert("subscription_grant".to_string(), QueryValue::Bool(true));
    initial_value.insert("sources_count".to_string(), QueryValue::Int(1));
    response.results.insert(
        "my_sub".to_string(),
        QueryResult::with_value(QueryValue::Map(initial_value)),
    );

    crate::db_handler::subscribe_handler::activate_subscriptions(
        &conn,
        &db,
        "test_db",
        &batch,
        &mut response,
        Actor::System,
    )
    .await;

    let qr = response
        .results
        .get("my_sub")
        .expect("my_sub result missing");
    let value = qr.value.as_ref().expect("value missing");
    let sub_id = match value {
        QueryValue::Map(m) => match m.get("sub") {
            Some(QueryValue::Int(id)) => *id as u64,
            other => panic!("expected sub field as Int, got {:?}", other),
        },
        other => panic!("expected Map value, got {:?}", other),
    };
    assert_eq!(sub_id, 1, "first subscription should get sub_id = 1");
    assert_eq!(registry.count(), 1);
}

#[tokio::test]
async fn activate_subscriptions_enforces_per_connection_cap() {
    // Finding 2b-i: a connection already at its subscription cap must have
    // further Subscribe ops rejected (error injected into the alias result),
    // not silently accepted as new bridge tasks.
    let db = Arc::new(ShamirDb::init_memory().await.unwrap());
    // The subscribed repo and table must exist: a bridge whose source is unavailable exits before
    // attaching, and the activation barrier then returns with the slot already released.
    db.create_db("test_db").await.expect("create_db");
    let repo_config =
        RepoConfig::new("main", BoxRepoFactory::in_memory()).add_table(TableConfig::new("users"));
    db.add_repo("test_db", repo_config).await.expect("add_repo");

    let registry = Arc::new(SubscriptionRegistry::with_cap(2));
    let push: Arc<dyn PushSink> = Arc::new(NoopPush);

    let conn = ConnectionServices {
        conn_id: 1,
        push: Some(push),
        extensions: Some(registry.clone() as Arc<dyn std::any::Any + Send + Sync>),
    };

    let make_source = || SubscriptionSource {
        table: TableRef {
            repo: "main".into(),
            table: "users".into(),
        },
        filter: None,
        events: Default::default(),
    };
    let make_op = || {
        BatchOp::Subscribe(SubscribeOp {
            subscribe: vec![make_source()],
            deliver: DeliverMode::Records,
            initial: false,
            from_version: None,
        })
    };

    // Three Subscribe ops in one batch; cap is 2 → the third is rejected.
    let mut queries: TMap<String, QueryEntry> = Default::default();
    for alias in ["s1", "s2", "s3"] {
        queries.insert(
            alias.to_string(),
            QueryEntry {
                op: make_op(),
                return_result: true,
                after: Vec::new(),
                when: None,
                abort_on_skip: false,
            },
        );
    }

    let batch = BatchRequest {
        id: QueryValue::Int(1),
        name: None,
        transactional: false,
        isolation: None,
        visibility_wait: None,
        durability: None,
        index_visibility: None,
        queries,
        return_all: true,
        return_only: None,
        limits: BatchLimits::default(),
        interner_epochs: Default::default(),
        result_encoding: ResultEncoding::default(),
    };

    let mut response = BatchResponse {
        id: QueryValue::Int(1),
        results: Default::default(),
        execution_plan: vec![],
        edge_provenance: Default::default(),
        execution_time_us: 0,
        transaction: None,
        interner_delta: Default::default(),
    };
    for alias in ["s1", "s2", "s3"] {
        let mut v = new_map();
        v.insert("subscription_grant".to_string(), QueryValue::Bool(true));
        response.results.insert(
            alias.to_string(),
            QueryResult::with_value(QueryValue::Map(v)),
        );
    }

    crate::db_handler::subscribe_handler::activate_subscriptions(
        &conn,
        &db,
        "test_db",
        &batch,
        &mut response,
        Actor::System,
    )
    .await;

    // Exactly 2 subscriptions active (the cap); the 3rd was rejected.
    assert_eq!(registry.count(), 2, "cap must bound active subscriptions");

    // Count how many aliases carry a `sub` id vs an `error`.
    let mut granted = 0usize;
    let mut rejected = 0usize;
    for alias in ["s1", "s2", "s3"] {
        let qr = response.results.get(alias).unwrap();
        if let Some(QueryValue::Map(m)) = qr.value.as_ref() {
            if m.get("sub").is_some() {
                granted += 1;
            }
            if m.get("error").is_some() {
                rejected += 1;
            }
        }
    }
    assert_eq!(granted, 2, "two subscriptions granted");
    assert_eq!(rejected, 1, "one subscription rejected at the cap");
}

/// Regression (finding 2b / former #513): when a bridge task exits on its OWN
/// — natural completion, internal error, or the CRIT-5 all-sources-denied
/// abort — WITHOUT any explicit client `Unsubscribe`, its registry slot must
/// be released. Before the RAII `SubscriptionSlotGuard` fix the `active`
/// counter and `subs` entry were only ever decremented by `remove()` /
/// `close_all()`, so a self-exiting bridge permanently leaked its slot for the
/// life of the connection.
///
/// We drive the self-exit deterministically via an EMPTY `subscribe` list:
/// `bridge_task` builds no authorized sources and returns early
/// (`authorized_sources.is_empty()`), so the bridge finishes almost
/// immediately with no dependency on a live changefeed. Synchronisation avoids
/// a flaky fixed `sleep`: we poll `registry.count()` in a bounded
/// `yield_now()` retry loop — the guard's `Drop` fires as soon as the spawned
/// task is scheduled and completes, and yielding hands the runtime back to it.
#[tokio::test]
async fn bridge_self_exit_releases_registry_slot() {
    let db = Arc::new(ShamirDb::init_memory().await.unwrap());

    let registry = Arc::new(SubscriptionRegistry::new());
    let push: Arc<dyn PushSink> = Arc::new(NoopPush);

    let conn = ConnectionServices {
        conn_id: 1,
        push: Some(push),
        extensions: Some(registry.clone() as Arc<dyn std::any::Any + Send + Sync>),
    };

    // Empty `subscribe` list → the bridge authorizes zero sources and returns
    // early. No explicit Unsubscribe is ever sent.
    let subscribe_op = SubscribeOp {
        subscribe: vec![],
        deliver: DeliverMode::Records,
        initial: false,
        from_version: None,
    };

    let mut queries: TMap<String, QueryEntry> = Default::default();
    queries.insert(
        "self_exit".to_string(),
        QueryEntry {
            op: BatchOp::Subscribe(subscribe_op),
            return_result: true,
            after: Vec::new(),
            when: None,
            abort_on_skip: false,
        },
    );

    let batch = BatchRequest {
        id: QueryValue::Int(1),
        name: None,
        transactional: false,
        isolation: None,
        visibility_wait: None,
        durability: None,
        index_visibility: None,
        queries,
        return_all: true,
        return_only: None,
        limits: BatchLimits::default(),
        interner_epochs: Default::default(),
        result_encoding: ResultEncoding::default(),
    };

    let mut response = BatchResponse {
        id: QueryValue::Int(1),
        results: Default::default(),
        execution_plan: vec![],
        edge_provenance: Default::default(),
        execution_time_us: 0,
        transaction: None,
        interner_delta: Default::default(),
    };
    let mut v = new_map();
    v.insert("subscription_grant".to_string(), QueryValue::Bool(true));
    response.results.insert(
        "self_exit".to_string(),
        QueryResult::with_value(QueryValue::Map(v)),
    );

    crate::db_handler::subscribe_handler::activate_subscriptions(
        &conn,
        &db,
        "test_db",
        &batch,
        &mut response,
        Actor::System,
    )
    .await;

    // The activation barrier waits for the bridge; a bridge that exits on its own (here: no
    // authorized source) has already dropped its slot guard by the time the ack is produced.
    // Poll anyway (bounded `yield_now`, no sleep) so a slow guard `Drop` cannot make this flaky.
    let mut released = false;
    for _ in 0..10_000 {
        if registry.count() == 0 {
            released = true;
            break;
        }
        tokio::task::yield_now().await;
    }
    assert!(
        released,
        "self-exiting bridge task must release its registry slot (count back to 0)"
    );
}

#[tokio::test]
async fn failed_alias_keeps_healthy_initial_pushes_closed() {
    struct RecordingPush(std::sync::Mutex<Vec<Vec<u8>>>, Notify);
    impl PushSink for RecordingPush {
        fn try_push(&self, frame: Vec<u8>) -> Result<(), PushRejected> {
            self.0.lock().unwrap().push(frame);
            self.1.notify_one();
            Ok(())
        }
    }

    let db = Arc::new(ShamirDb::init_memory().await.unwrap());
    db.create_db("test_db").await.unwrap();
    db.add_repo(
        "test_db",
        RepoConfig::new("main", BoxRepoFactory::in_memory()).add_table(TableConfig::new("users")),
    )
    .await
    .unwrap();
    let registry = Arc::new(SubscriptionRegistry::new());
    let sink = Arc::new(RecordingPush(
        std::sync::Mutex::new(Vec::new()),
        Notify::new(),
    ));
    let conn = ConnectionServices {
        conn_id: 3,
        push: Some(sink.clone()),
        extensions: Some(registry.clone() as Arc<dyn std::any::Any + Send + Sync>),
    };
    let source = |table: &str| SubscriptionSource {
        table: TableRef {
            repo: "main".into(),
            table: table.into(),
        },
        filter: None,
        events: Default::default(),
    };
    let mut queries: TMap<String, QueryEntry> = Default::default();
    for (alias, table, initial) in [("a_healthy", "users", true), ("z_fails", "absent", false)] {
        queries.insert(
            alias.into(),
            QueryEntry {
                op: BatchOp::Subscribe(SubscribeOp {
                    subscribe: vec![source(table)],
                    deliver: DeliverMode::Records,
                    initial,
                    from_version: None,
                }),
                return_result: true,
                after: Vec::new(),
                when: None,
                abort_on_skip: false,
            },
        );
    }
    let batch = BatchRequest {
        id: QueryValue::Int(1),
        name: None,
        transactional: false,
        isolation: None,
        visibility_wait: None,
        durability: None,
        index_visibility: None,
        queries,
        return_all: true,
        return_only: None,
        limits: BatchLimits::default(),
        interner_epochs: Default::default(),
        result_encoding: ResultEncoding::default(),
    };
    let mut response = BatchResponse {
        id: QueryValue::Int(1),
        results: Default::default(),
        execution_plan: vec![],
        edge_provenance: Default::default(),
        execution_time_us: 0,
        transaction: None,
        interner_delta: Default::default(),
    };
    for alias in ["a_healthy", "z_fails"] {
        let mut value = new_map();
        value.insert("subscription_grant".into(), QueryValue::Bool(true));
        response.results.insert(
            alias.into(),
            QueryResult::with_value(QueryValue::Map(value)),
        );
    }

    let hook = Arc::new(ActivationHook::new());
    let _release_hook = ActivationHookRelease(Arc::clone(&hook));
    let activation = ACTIVATION_HOOK.scope(
        hook.clone(),
        crate::db_handler::subscribe_handler::activate_subscriptions(
            &conn,
            &db,
            "test_db",
            &batch,
            &mut response,
            Actor::System,
        ),
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut entered = Box::pin(hook.entered.notified());
    let mut failing = Box::pin(hook.failing_entered.notified());
    let mut gate_waiting = Box::pin(hook.waiting_on_request_gate.notified());
    let mut pushed = Box::pin(sink.1.notified());
    entered.as_mut().enable();
    failing.as_mut().enable();
    gate_waiting.as_mut().enable();
    pushed.as_mut().enable();
    let mut activation = Box::pin(activation);
    tokio::time::timeout_at(deadline, async {
        tokio::select! {
            _ = &mut entered => {},
            _ = &mut activation => panic!("activation ended before healthy bridge was ready"),
        }
        tokio::select! {
            _ = &mut failing => {},
            _ = &mut activation => panic!("activation ended before failing alias reached its pause"),
        }
    }).await.expect("bridge readiness deadline");
    hook.release.notify_one();
    let activation_done = tokio::time::timeout_at(deadline, async {
        tokio::select! {
            _ = &mut gate_waiting => false,
            _ = &mut pushed => true,
        }
    })
    .await
    .expect("gate-or-push deadline");
    hook.failing_release.notify_one();
    if activation_done {
        hook.release.notify_one();
        let _ = tokio::time::timeout_at(deadline, &mut activation)
            .await
            .expect("activation failure deadline");
        panic!("healthy initial Ready escaped before failed alias activation");
    }
    let failed = tokio::time::timeout_at(deadline, &mut activation)
        .await
        .expect("activation failure deadline");
    hook.release.notify_one();
    assert!(failed, "missing-table alias must fail activation");
    let refusal = failed.then(crate::db_handler::operator_state::table_unavailable_response);
    assert!(
        matches!(refusal, Some(shamir_query_types::wire::DbResponse::Error { ref code, ref message }) if code == "unknown_table" && message == "table is unavailable")
    );
    tokio::time::timeout_at(deadline, async {
        while registry.count() != 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("bridge slot drop deadline");
    assert!(
        sink.0.lock().unwrap().is_empty(),
        "healthy initial Ready must not escape failed request activation"
    );
}
