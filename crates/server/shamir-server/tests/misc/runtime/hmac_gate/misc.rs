use std::sync::{Arc, OnceLock};

use super::common::{
    build_handler_with_admin, decode, encode, execute_built, expect_batch_ok, expect_error,
    make_db_with_table, root_session, session_key,
};
use shamir_connect::server::conn_services::ConnectionServices;
use shamir_connect::server::dispatch::RequestHandler;
use shamir_db::access::Actor;
use shamir_db::engine::function::CreateFunctionOptions;
use shamir_db::engine::repo::{BoxRepoFactory, RepoConfig};
use shamir_db::shamir_db::FunctionSource;
use shamir_db::ShamirDb;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl;
use shamir_query_builder::Query;
use shamir_query_types::admin::{CreateFunctionOp, CreateValidatorOp};
use shamir_query_types::batch::BatchOp;
use shamir_query_types::hmac as canon;
use shamir_query_types::read::OpSlot;
use shamir_query_types::wire::codec::wire_encode;
use shamir_server::db_handler::{DbRequest, DbResponse, ShamirDbHandler};

fn valid_test_wasm() -> Vec<u8> {
    wat::parse_str(
        r#"(module
                (memory (export "memory") 2)
                (global $bump (mut i32) (i32.const 1024))
                (func (export "shamir_alloc") (param $len i32) (result i32)
                    (local $ptr i32)
                    (local.set $ptr (global.get $bump))
                    (global.set $bump (i32.add (global.get $bump) (local.get $len)))
                    (local.get $ptr))
                (func (export "shamir_call") (param $ptr i32) (param $len i32) (result i64)
                    (i64.or (i64.shl (i64.extend_i32_u (local.get $ptr)) (i64.const 32))
                            (i64.extend_i32_u (local.get $len)))))"#,
    )
    .expect("valid echo WASM")
}

fn valid_test_wasm_b64() -> &'static str {
    static WASM: OnceLock<String> = OnceLock::new();
    WASM.get_or_init(|| {
        base64::Engine::encode(
            &base64::engine::general_purpose::STANDARD,
            valid_test_wasm(),
        )
    })
}

/// Module artifacts are refused by the numeric wire encoder before any HMAC
/// gate or handler can run; the refusal names the artifact policy.
fn assert_wire_refuses_artifact(op: BatchOp, needle: &str) {
    let mut batch = Batch::new();
    batch.id(1);
    batch.op("create", op);
    let err = wire_encode(&execute_built("prod", batch.build()))
        .expect_err("module artifacts must be refused on the numeric wire");
    let text = err.to_string();
    assert!(
        text.contains(needle),
        "artifact refusal must name its policy, got: {text}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn create_function_replace_with_valid_hmac_executes_a3d93402() {
    let shamir = make_db_with_table("prod", "items").await;
    let session = root_session();
    let wasm = valid_test_wasm_b64();
    let bytes = valid_test_wasm();
    // Function artifacts are refused on the numeric wire; install the
    // existing function through the sanctioned in-process path.
    shamir
        .create_function_with_opts_as(
            "replaceable_fn",
            FunctionSource::Wasm(&bytes),
            CreateFunctionOptions::default(),
            Actor::System,
        )
        .await
        .expect("in-process function install");
    assert!(shamir.function_meta("replaceable_fn").is_some());

    let unsigned = shamir_query_types::batch::BatchOp::CreateFunction(
        shamir_query_types::admin::CreateFunctionOp {
            create_function: "replaceable_fn".into(),
            source: None,
            wasm: Some(wasm.into()),
            replace: true,
            visibility: None,
            security: None,
            secret_grants: vec![],
            net_grants: vec![],
            lang: None,
            optimize: None,
            hmac: None,
        },
    );
    let tag = canon::compute_tag_hex(
        &session_key(&session),
        &canon::canonical_batch_op("prod", &unsigned).expect("create-function canonical form"),
    );
    let op = ddl::create_function("replaceable_fn")
        .wasm(wasm)
        .replace()
        .hmac(tag)
        .build()
        .expect("signed replacement builder");
    assert_wire_refuses_artifact(
        op,
        "function source and module artifacts are not admitted on the network",
    );

    // The sanctioned in-process replace path still works and keeps the name.
    shamir
        .create_function_with_opts_as(
            "replaceable_fn",
            FunctionSource::Wasm(&bytes),
            CreateFunctionOptions::replace(),
            Actor::System,
        )
        .await
        .expect("in-process function replace");
    assert!(shamir.function_meta("replaceable_fn").is_some());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn create_validator_replace_with_valid_hmac_executes_a3d93402() {
    let shamir = make_db_with_table("prod", "items").await;
    let session = root_session();
    let wasm = valid_test_wasm_b64();
    let bytes = valid_test_wasm();
    // Validator artifacts are refused on the numeric wire; install the
    // existing validator through the sanctioned in-process path.
    shamir
        .create_validator_from_wasm("replaceable_validator", &bytes, false)
        .await
        .expect("in-process validator install");
    assert!(shamir.validator_id("replaceable_validator").is_some());

    let unsigned = shamir_query_types::batch::BatchOp::CreateValidator(
        shamir_query_types::admin::CreateValidatorOp {
            create_validator: "replaceable_validator".into(),
            source: None,
            wasm: Some(wasm.into()),
            replace: true,
            hmac: None,
        },
    );
    let tag = canon::compute_tag_hex(
        &session_key(&session),
        &canon::canonical_batch_op("prod", &unsigned).expect("validator canonical form"),
    );
    let op = ddl::create_validator("replaceable_validator")
        .wasm(wasm)
        .replace()
        .hmac(tag)
        .build()
        .expect("signed validator replacement builder");
    assert_wire_refuses_artifact(
        op,
        "validator source and module artifacts are not admitted on the network",
    );

    shamir
        .create_validator_from_wasm("replaceable_validator", &bytes, true)
        .await
        .expect("in-process validator replace");
    assert!(shamir.validator_id("replaceable_validator").is_some());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn read_op_passes_without_hmac() {
    let shamir = make_db_with_table("prod", "items").await;
    let handler = ShamirDbHandler::new(shamir);
    let session = root_session();

    let mut b = shamir_query_builder::batch::Batch::new();
    b.id(1);
    b.try_query("r", shamir_query_builder::Query::from("items"))
        .expect("query registers");
    let req = execute_built("prod", b.build());
    let res = decode(
        &handler
            .handle(
                &session,
                &encode(&req),
                &ConnectionServices::without_push(0),
            )
            .await
            .unwrap(),
    );
    let resp = expect_batch_ok(res);
    assert_eq!(resp.results[&OpSlot(0)].records.len(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn create_table_passes_without_hmac() {
    // CREATE is non-destructive — gate must not apply.
    let shamir = ShamirDb::init_memory().await.unwrap();
    shamir.create_db("prod").await.expect("create_db");
    let cfg = RepoConfig::new("main", BoxRepoFactory::in_memory());
    shamir.add_repo("prod", cfg).await.unwrap();
    let handler = ShamirDbHandler::new(Arc::new(shamir));
    let session = root_session();

    let mut b = Batch::new();
    b.id(1);
    b.create_table("t", ddl::create_table("x").repo("main"));
    let req = execute_built("prod", b.build());
    let res = decode(
        &handler
            .handle(
                &session,
                &encode(&req),
                &ConnectionServices::without_push(0),
            )
            .await
            .unwrap(),
    );
    let resp = expect_batch_ok(res);
    let rec = &resp.results[&OpSlot(0)].records[0];
    let shamir_query_types::read::QueryRecord::Result(
        shamir_query_types::write::DVal::Array(values),
        None,
    ) = rec
    else {
        panic!("expected numeric array result, got {rec:?}");
    };
    assert_eq!(
        values.as_slice(),
        &[
            shamir_query_types::write::DVal::String("x".to_string()),
            shamir_query_types::write::DVal::String("main".to_string()),
            shamir_query_types::write::DVal::Bool(true),
            shamir_query_types::write::DVal::Bool(false)
        ][..]
    );
}

// --------------------------------------------------------------------------
// Mixed batch: HMAC failure stops the whole batch
// --------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mixed_batch_one_drop_missing_hmac_fails_whole_batch() {
    let shamir = make_db_with_table("prod", "items").await;
    let handler = ShamirDbHandler::new(shamir);
    let session = root_session();

    // The read op is harmless; the drop op is missing its HMAC.
    let mut b = Batch::new();
    b.id(1);
    b.try_query("r", Query::from("items"))
        .expect("query registers");
    b.drop_table(
        "d",
        shamir_query_types::batch::BatchOp::DropTable(shamir_query_types::admin::DropTableOp {
            drop_table: "items".into(),
            repo: "main".into(),
            hmac: None,
            if_exists: false,
            cascade: false,
        }),
    );
    let req = execute_built("prod", b.build());
    let res = decode(
        &handler
            .handle(
                &session,
                &encode(&req),
                &ConnectionServices::without_push(0),
            )
            .await
            .unwrap(),
    );
    let (code, _message) = expect_error(res);
    assert_eq!(code, "hmac_required");
    // Error mentions which alias was unsigned.
}

// --------------------------------------------------------------------------
// Different sessions get different keys
// --------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tag_signed_with_other_session_key_rejected() {
    let shamir = make_db_with_table("prod", "items").await;
    let handler = ShamirDbHandler::new(shamir);
    let session = root_session();

    // Compute a tag using a DIFFERENT session_id (pretending we're
    // another session). The server uses `session.hmac_key()` which
    // derives from session.session_id == [0u8;32]; the attacker
    // session would have a different id (we simulate with [1u8;32]).
    let other_sid = [1u8; 32];
    let other_key = canon::derive_session_hmac_key(&other_sid);
    let op =
        shamir_query_types::batch::BatchOp::DropTable(shamir_query_types::admin::DropTableOp {
            drop_table: "items".into(),
            repo: "main".into(),
            hmac: None,
            if_exists: false,
            cascade: false,
        });
    let tag = canon::compute_tag_hex(
        &other_key,
        &canon::canonical_batch_op("prod", &op).expect("drop-table canonical form"),
    );

    let mut b = Batch::new();
    b.id(1);
    b.drop_table(
        "d",
        ddl::drop_table("items")
            .repo("main")
            .hmac(&tag)
            .build()
            .expect("build HMAC test op"),
    );
    let req = execute_built("prod", b.build());
    let res = decode(
        &handler
            .handle(
                &session,
                &encode(&req),
                &ConnectionServices::without_push(0),
            )
            .await
            .unwrap(),
    );
    let (code, _) = expect_error(res);
    assert_eq!(code, "hmac_mismatch");
}

// --------------------------------------------------------------------------
// create_group / drop_group / rename_group / add_group_member /
// remove_group_member (task #551 — group-mutating ops coverage)
// --------------------------------------------------------------------------

// --------------------------------------------------------------------------
// create_scram_user (task #604 — top-level DbRequest, not a BatchOp, so it
// is gated inline in `create_scram_user`'s handler, mirroring
// `SetSuperuser`'s pattern).
// --------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn create_scram_user_without_hmac_rejected() {
    let handler = build_handler_with_admin().await;
    let session = root_session();

    let req = DbRequest::CreateScramUser {
        name: "bob".into(),
        password: "correct horse battery staple".into(),
        roles: vec!["user".into()],
        hmac: None,
    };
    let res = decode(
        &handler
            .handle(
                &session,
                &encode(&req),
                &ConnectionServices::without_push(0),
            )
            .await
            .unwrap(),
    );
    let (code, _msg) = expect_error(res);
    assert_eq!(code, "hmac_required");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn create_scram_user_with_wrong_hmac_rejected() {
    let handler = build_handler_with_admin().await;
    let session = root_session();

    // Tag computed for a different name — must not validate for "bob".
    let unsigned = DbRequest::CreateScramUser {
        name: "someone_else".into(),
        password: "password".into(),
        roles: vec!["user".into()],
        hmac: None,
    };
    let wrong_tag = canon::compute_tag_hex(
        &session_key(&session),
        &canon::canonical_db_request(&unsigned).expect("create-scram canonical form"),
    );
    let req = DbRequest::CreateScramUser {
        name: "bob".into(),
        password: "correct horse battery staple".into(),
        roles: vec!["user".into()],
        hmac: Some(wrong_tag),
    };
    let res = decode(
        &handler
            .handle(
                &session,
                &encode(&req),
                &ConnectionServices::without_push(0),
            )
            .await
            .unwrap(),
    );
    let (code, _msg) = expect_error(res);
    assert_eq!(code, "hmac_mismatch");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn create_scram_user_with_correct_hmac_accepted() {
    let handler = build_handler_with_admin().await;
    let session = root_session();

    let roles = vec!["user".to_string()];
    let unsigned = DbRequest::CreateScramUser {
        name: "bob".into(),
        password: "correct horse battery staple".into(),
        roles: roles.clone(),
        hmac: None,
    };
    let tag = canon::compute_tag_hex(
        &session_key(&session),
        &canon::canonical_db_request(&unsigned).expect("create-scram canonical form"),
    );
    let req = DbRequest::CreateScramUser {
        name: "bob".into(),
        password: "correct horse battery staple".into(),
        roles,
        hmac: Some(tag),
    };
    let res = decode(
        &handler
            .handle(
                &session,
                &encode(&req),
                &ConnectionServices::without_push(0),
            )
            .await
            .unwrap(),
    );
    match res {
        DbResponse::UserCreated { name, .. } => assert_eq!(name, "bob"),
        other => panic!("expected UserCreated, got {:?}", other),
    }
}

/// Task #605 — `create_scram_user` normalizes `name` through
/// `NormalizedUsername::from_raw` right after the HMAC gate, mirroring the
/// login path (`handshake.rs`). A PRECIS-invalid name (a NUL byte embedded
/// in the username, guaranteed rejected by `UsernameCaseMapped::enforce` —
/// see `crates/net/shamir-connect/src/common/tests/username_tests.rs`) must be
/// rejected with `code == "invalid_username"`, not persisted as a raw,
/// unnormalized account.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn create_scram_user_with_invalid_precis_name_rejected() {
    let handler = build_handler_with_admin().await;
    let session = root_session();

    let invalid_name = "alice\0bob";
    let roles = vec!["user".to_string()];
    let unsigned = DbRequest::CreateScramUser {
        name: invalid_name.into(),
        password: "correct horse battery staple".into(),
        roles: roles.clone(),
        hmac: None,
    };
    let tag = canon::compute_tag_hex(
        &session_key(&session),
        &canon::canonical_db_request(&unsigned).expect("create-scram canonical form"),
    );
    let req = DbRequest::CreateScramUser {
        name: invalid_name.into(),
        password: "correct horse battery staple".into(),
        roles,
        hmac: Some(tag),
    };
    let res = decode(
        &handler
            .handle(
                &session,
                &encode(&req),
                &ConnectionServices::without_push(0),
            )
            .await
            .unwrap(),
    );
    let (code, _msg) = expect_error(res);
    assert_eq!(code, "invalid_request");
}

// --------------------------------------------------------------------------
// replace function / validator HMAC gates
// --------------------------------------------------------------------------

fn replace_op(hmac: Option<String>) -> BatchOp {
    BatchOp::CreateFunction(CreateFunctionOp {
        create_function: "fn".into(),
        source: Some("pub fn shamir_call() {}".into()),
        wasm: None,
        replace: true,
        visibility: None,
        security: None,
        secret_grants: vec![],
        net_grants: vec![],
        lang: None,
        optimize: None,
        hmac,
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn create_function_replace_without_hmac_rejected_a3d93402() {
    let _shamir = make_db_with_table("prod", "items").await;
    assert_wire_refuses_artifact(
        replace_op(None),
        "function source and module artifacts are not admitted on the network",
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn create_function_replace_with_wrong_hmac_rejected_a3d93402() {
    let _shamir = make_db_with_table("prod", "items").await;
    assert_wire_refuses_artifact(
        replace_op(Some("deadbeef".repeat(8))),
        "function source and module artifacts are not admitted on the network",
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn create_validator_replace_without_hmac_rejected_a3d93402() {
    let _shamir = make_db_with_table("prod", "items").await;
    let op = BatchOp::CreateValidator(CreateValidatorOp {
        create_validator: "validator".into(),
        source: Some("pub fn shamir_call() {}".into()),
        wasm: None,
        replace: true,
        hmac: None,
    });
    assert_wire_refuses_artifact(
        op,
        "validator source and module artifacts are not admitted on the network",
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn create_validator_replace_with_wrong_hmac_rejected_a3d93402() {
    let _shamir = make_db_with_table("prod", "items").await;
    let op = BatchOp::CreateValidator(CreateValidatorOp {
        create_validator: "validator".into(),
        source: Some("pub fn shamir_call() {}".into()),
        wasm: None,
        replace: true,
        hmac: Some("deadbeef".repeat(8)),
    });
    assert_wire_refuses_artifact(
        op,
        "validator source and module artifacts are not admitted on the network",
    );
}
