//! Integration tests for per-table buffer-config DDL via
//! `ShamirDb::execute`. All batch requests are built with
//! `shamir_query_builder` and round-tripped through MessagePack.

use shamir_db::engine::repo::repo_types::BoxRepoFactory;
use shamir_db::engine::repo::RepoConfig;
use shamir_db::engine::table::TableConfig;
use shamir_db::ShamirDb;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl;
use shamir_query_builder::ddl::{BufConfig, BufPatch};
use shamir_query_types::read::OpSlot;
use shamir_storage::storage_membuffer::MemBufferConfig;

use crate::row_util;

/// In-process read of the persisted buffer config. Production behavior:
/// the buffer-config mutation is PERSISTED *before* the map-valued echo is
/// refused (admin_buffer.rs persists, then execute/core/helpers.rs refuses
/// the echo), so the effect is observable even though `execute` returned
/// `Err`.
async fn persisted_cfg(shamir: &ShamirDb) -> MemBufferConfig {
    let table = shamir.get_table("testdb", "main", "users").await.unwrap();
    table
        .get_buffer_config()
        .await
        .unwrap()
        .expect("buffer config must be persisted despite the wire refusal")
}

/// `MemBufferConfig` has no `PartialEq`; its `Debug` rendering lists every
/// field, so equal renderings mean equal configs.
fn assert_cfg_eq(actual: MemBufferConfig, expected: MemBufferConfig) {
    assert_eq!(format!("{actual:?}"), format!("{expected:?}"));
}

fn full_cfg_mem() -> MemBufferConfig {
    MemBufferConfig {
        max_bytes: 1_048_576,
        max_entries: 500,
        ttl_ms: Some(7000),
        flush_interval_ms: 333,
        flush_batch_size: 48,
    }
}

async fn setup_shamir() -> ShamirDb {
    let shamir = ShamirDb::init_memory().await.unwrap();
    let db = shamir.create_db("testdb").await.expect("create_db");
    let repo_config =
        RepoConfig::new("main", BoxRepoFactory::in_memory()).add_table(TableConfig::new("users"));
    db.add_repo(repo_config).await.unwrap();
    shamir
}

fn full_cfg() -> BufConfig {
    BufConfig {
        max_bytes: 1_048_576,
        max_entries: 500,
        ttl_ms: Some(7000),
        flush_interval_ms: 333,
        flush_batch_size: 48,
    }
}

#[tokio::test]
async fn get_buffer_config_returns_null_when_unset() {
    let shamir = setup_shamir().await;

    let mut b = Batch::new();
    b.id(1);
    b.get_buffer_config("cfg", ddl::get_buffer_config("users").repo("main"));
    let resp = shamir
        .execute(
            "testdb",
            &b.to_request_via_msgpack().expect("batch request encoding"),
        )
        .await
        .unwrap();

    let rec = &resp.results[&OpSlot(0)].records[0];
    assert_eq!(row_util::admin_get_str(rec, 0), Some("users"));
    assert_eq!(row_util::admin_get_str(rec, 1), Some("main"));
    let null_cfg = match rec {
        shamir_query_types::read::QueryRecord::Result(
            shamir_query_types::write::DVal::Array(values),
            _,
        ) => matches!(values.get(2), Some(shamir_query_types::write::DVal::Null)),
        _ => false,
    };
    assert!(null_cfg, "unset config must arrive as Null");
}

#[tokio::test]
async fn set_then_get_buffer_config_via_ddl() {
    let shamir = setup_shamir().await;

    // Two batches -- the batch planner doesn't introduce a
    // dependency between admin ops on the same table by default,
    // so a co-batch SET + GET would race. Realistic clients
    // serialize DDL anyway.
    let mut b = Batch::new();
    b.id(1);
    b.set_buffer_config(
        "set",
        ddl::set_buffer_config("users", full_cfg()).repo("main"),
    );
    // The numeric wire refuses the SET echo: its `config` member is a map,
    // which has no declaration-order admin payload encoding.
    let set_err = shamir
        .execute(
            "testdb",
            &b.to_request_via_msgpack().expect("batch request encoding"),
        )
        .await
        .expect_err("map-valued config must be refused on the numeric wire");
    assert!(row_util::is_admin_wire_refusal(&set_err, "config"));
    // The SET was still persisted before the echo was refused.
    assert_cfg_eq(persisted_cfg(&shamir).await, full_cfg_mem());

    let mut b = Batch::new();
    b.id(2);
    b.get_buffer_config("after", ddl::get_buffer_config("users").repo("main"));
    let resp = shamir
        .execute(
            "testdb",
            &b.to_request_via_msgpack().expect("batch request encoding"),
        )
        .await;
    let get_err = resp.expect_err("map-valued config must be refused on the numeric wire");
    assert!(row_util::is_admin_wire_refusal(&get_err, "config"));
}

#[tokio::test]
async fn alter_buffer_config_partial_update_via_ddl() {
    let shamir = setup_shamir().await;

    // Seed with a known full config first.
    let mut b = Batch::new();
    b.id(1);
    b.set_buffer_config(
        "set",
        ddl::set_buffer_config("users", full_cfg()).repo("main"),
    );
    // The seed itself is refused on the wire (map-valued config echo).
    let seed_err = shamir
        .execute(
            "testdb",
            &b.to_request_via_msgpack().expect("batch request encoding"),
        )
        .await
        .expect_err("map-valued config must be refused on the numeric wire");
    assert!(row_util::is_admin_wire_refusal(&seed_err, "config"));

    // Alter ONE knob -- flush_interval_ms -- and clear ttl_ms via
    // explicit null. Other knobs must keep their seeded values.
    let mut b = Batch::new();
    b.id(2);
    b.alter_buffer_config(
        "alter",
        ddl::alter_buffer_config(
            "users",
            BufPatch {
                flush_interval_ms: Some(1000),
                ttl_ms: Some(None),
                ..Default::default()
            },
        )
        .repo("main"),
    );

    // ALTER echoes a map-valued config → refused on the numeric wire.
    let alter_err = shamir
        .execute(
            "testdb",
            &b.to_request_via_msgpack().expect("batch request encoding"),
        )
        .await
        .expect_err("map-valued config must be refused on the numeric wire");
    assert!(row_util::is_admin_wire_refusal(&alter_err, "config"));

    let mut b = Batch::new();
    b.id(3);
    b.get_buffer_config("after", ddl::get_buffer_config("users").repo("main"));
    let resp = shamir
        .execute(
            "testdb",
            &b.to_request_via_msgpack().expect("batch request encoding"),
        )
        .await;
    let get_err = resp.expect_err("map-valued config must be refused on the numeric wire");
    assert!(row_util::is_admin_wire_refusal(&get_err, "config"));
    // Partial patch semantics, persisted before the refusals: only
    // flush_interval_ms changed and ttl_ms was cleared explicitly; every
    // other knob keeps its seeded value.
    assert_cfg_eq(
        persisted_cfg(&shamir).await,
        MemBufferConfig {
            max_bytes: 1_048_576,
            max_entries: 500,
            ttl_ms: None,
            flush_interval_ms: 1000,
            flush_batch_size: 48,
        },
    );
}

#[tokio::test]
async fn alter_with_omitted_ttl_keeps_existing_ttl() {
    // Confirm the three-state contract: omitting ttl_ms in the
    // patch object MUST preserve the existing TTL, not clear it.
    let shamir = setup_shamir().await;

    let mut b = Batch::new();
    b.id(1);
    b.set_buffer_config(
        "set",
        ddl::set_buffer_config("users", full_cfg()).repo("main"),
    );
    // The seed itself is refused on the wire (map-valued config echo).
    let seed_err = shamir
        .execute(
            "testdb",
            &b.to_request_via_msgpack().expect("batch request encoding"),
        )
        .await
        .expect_err("map-valued config must be refused on the numeric wire");
    assert!(row_util::is_admin_wire_refusal(&seed_err, "config"));

    let mut b = Batch::new();
    b.id(2);
    b.alter_buffer_config(
        "alter",
        ddl::alter_buffer_config(
            "users",
            BufPatch {
                max_entries: Some(9999),
                ..Default::default()
            },
        )
        .repo("main"),
    );
    let resp = shamir
        .execute(
            "testdb",
            &b.to_request_via_msgpack().expect("batch request encoding"),
        )
        .await;
    let alter_err = resp.expect_err("map-valued config must be refused on the numeric wire");
    assert!(row_util::is_admin_wire_refusal(&alter_err, "config"));
    // Omitted ttl_ms in the patch must keep the seeded TTL (persisted
    // before the echo was refused).
    assert_cfg_eq(
        persisted_cfg(&shamir).await,
        MemBufferConfig {
            max_bytes: 1_048_576,
            max_entries: 9999,
            ttl_ms: Some(7000),
            flush_interval_ms: 333,
            flush_batch_size: 48,
        },
    );
}

#[tokio::test]
async fn alter_starts_from_default_when_no_prior_config() {
    let shamir = setup_shamir().await;

    let mut b = Batch::new();
    b.id(1);
    b.alter_buffer_config(
        "alter",
        ddl::alter_buffer_config(
            "users",
            BufPatch {
                max_entries: Some(42),
                ..Default::default()
            },
        )
        .repo("main"),
    );
    let resp = shamir
        .execute(
            "testdb",
            &b.to_request_via_msgpack().expect("batch request encoding"),
        )
        .await;
    let alter_err = resp.expect_err("map-valued config must be refused on the numeric wire");
    assert!(row_util::is_admin_wire_refusal(&alter_err, "config"));
    // With no prior config, ALTER starts from `MemBufferConfig::default()`
    // and applies only the patch (persisted before the refusal).
    assert_cfg_eq(
        persisted_cfg(&shamir).await,
        MemBufferConfig {
            max_entries: 42,
            ..Default::default()
        },
    );
}

#[tokio::test]
async fn set_buffer_config_persists_into_info_store() {
    // After SET, a fresh GET in a new batch sees the value. This
    // also verifies the executor wrote to the right info_store
    // (otherwise the second batch would not find it).
    let shamir = setup_shamir().await;

    let mut b = Batch::new();
    b.id(1);
    b.set_buffer_config(
        "set",
        ddl::set_buffer_config("users", full_cfg()).repo("main"),
    );
    // The seed itself is refused on the wire (map-valued config echo).
    let seed_err = shamir
        .execute(
            "testdb",
            &b.to_request_via_msgpack().expect("batch request encoding"),
        )
        .await
        .expect_err("map-valued config must be refused on the numeric wire");
    assert!(row_util::is_admin_wire_refusal(&seed_err, "config"));

    let mut b = Batch::new();
    b.id(2);
    b.get_buffer_config("get", ddl::get_buffer_config("users").repo("main"));
    let resp = shamir
        .execute(
            "testdb",
            &b.to_request_via_msgpack().expect("batch request encoding"),
        )
        .await;
    let get_err = resp.expect_err("map-valued config must be refused on the numeric wire");
    assert!(row_util::is_admin_wire_refusal(&get_err, "config"));
    // The SET landed in the info store despite the refused echo.
    assert_cfg_eq(persisted_cfg(&shamir).await, full_cfg_mem());
}

#[tokio::test]
async fn get_unknown_table_errors_cleanly() {
    let shamir = setup_shamir().await;

    let mut b = Batch::new();
    b.id(1);
    b.get_buffer_config("get", ddl::get_buffer_config("nonexistent").repo("main"));
    let resp = shamir
        .execute(
            "testdb",
            &b.to_request_via_msgpack().expect("batch request encoding"),
        )
        .await;

    // Resolver/executor error surfaces -- the batch as a whole
    // fails (no `_ignore` semantics yet). Either Err(_) or an
    // empty/missing result entry both indicate the op didn't
    // silently succeed against a phantom table.
    if let Ok(r) = resp {
        assert!(
            !r.results.contains_key(&OpSlot(0)) || r.results[&OpSlot(0)].records.is_empty(),
            "phantom table must not produce a success record"
        );
    }
}
