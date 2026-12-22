//! Function and validator artifacts inside an application schema migration.

use shamir_client::builder::ddl;
use shamir_client::builder::FilterValue;
use shamir_client::builder::SchemaMigration;
use shamir_client::schema_migration::{ApplicationMigrationSet, SchemaMigrationTarget};
use shamir_client::QueryValue;
use shamir_query_types::write::DVal;
use shamir_types::types::record_id::RecordId;

use super::fixture::{module_returning, Fixture};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn migration_checks_and_creates_artifacts_over_the_network() {
    let fixture = Fixture::boot("artifactmig").await;
    let module = module_returning(b"\xa3one");
    let body = SchemaMigration::new("mig-artifacts", 1, "stored code")
        .op(ddl::check_function()
            .wasm(module.as_str())
            .build()
            .expect("check builder"))
        .expect("check is admitted")
        .op(ddl::create_function("mig_fn")
            .wasm(module.as_str())
            .build()
            .expect("function builder"))
        .expect("create function is admitted")
        .op(ddl::create_validator("mig_guard")
            .wasm(module_returning(b"\xc0"))
            .build()
            .expect("validator builder"))
        .expect("create validator is admitted")
        .build()
        .expect("migration body validates");
    let set = ApplicationMigrationSet::new(vec![body]).expect("migration set");

    // The mismatch echo names the serving database identity.
    let probe = fixture
        .client
        .status(
            &fixture.db,
            SchemaMigrationTarget {
                database_identity: RecordId::from_ts_seq(1, 1),
            },
            &set,
        )
        .await
        .expect("status");
    let target = SchemaMigrationTarget {
        database_identity: probe.reported_target.database_identity,
    };

    let applied = fixture
        .client
        .apply_next(&fixture.db, target, &set)
        .await
        .expect("apply");
    assert_eq!(applied.status, "applied");

    let result = fixture
        .client
        .call(&fixture.db, "main", "mig_fn", Vec::<FilterValue>::new())
        .await
        .expect("call");
    assert_eq!(result, QueryValue::Str("one".into()));
    assert_eq!(
        fixture.admin(ddl::export_function("mig_fn")).await[0],
        DVal::String(module)
    );

    fixture.shutdown().await;
}
