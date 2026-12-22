//! Catalogue changes made while the real protocol copies: what a backup would
//! copy only in part is refused, the rest restores.

use std::cell::Cell;

use shamir_db::engine::repo::{BoxRepoFactory, RepoConfig};
use shamir_db::engine::validator::WriteOp;
use shamir_db::DbError;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl;
use shamir_types::access::Actor;

use super::dropped_during_backup_tests::{back_up, restore_and_boot, rows};
use super::fixture::{bounded, insert_row_in, name_scope, on_big_stack, Fixture};

/// The wire code a DDL batch is refused with.
fn refusal(fixture: &Fixture, batch: &Batch) -> Option<String> {
    let request = batch.try_build().expect("batch");
    let error = fixture
        .runtime
        .block_on(bounded("ddl", fixture.db.execute("app", &request)))
        .expect_err("refused while a backup runs");
    error.code().map(str::to_string)
}

fn is_conflict<T>(result: Result<T, DbError>) -> bool {
    matches!(result, Err(DbError::Conflict(_)))
}

/// Everything that changes the catalogue and a repository together.
fn assert_refused(fixture: &Fixture) {
    let db = &fixture.db;
    let ops = || vec![WriteOp::Insert];
    fixture.runtime.block_on(async {
        assert!(is_conflict(
            db.rename_repo_as("app", "main", "other", Actor::System)
                .await
        ));
        assert!(is_conflict(db.rename_db("app", "elsewhere").await));
        assert!(is_conflict(
            db.bind_validator("app", "main", "extra", "none", ops(), 1500)
                .await
        ));
        assert!(is_conflict(
            db.unbind_validator("app", "main", "extra", "none").await
        ));
    });

    let (resolver, scope) = fixture
        .runtime
        .block_on(name_scope(db, "app", "main"))
        .expect("field scope");
    let rule = || {
        ddl::field(["name"])
            .string()
            .build(resolver.as_ref())
            .expect("rule")
    };
    let mut set = Batch::new();
    set.id(1);
    set.scopes([scope.clone()]);
    set.set_table_schema("set", ddl::set_table_schema("extra").rules(vec![rule()]));
    assert_eq!(refusal(fixture, &set).as_deref(), Some("tx_conflict"));
    let mut create = Batch::new();
    create.id(2);
    create.scopes([scope]);
    create.create_table("typed", ddl::create_table("typed").schema(vec![rule()]));
    assert_eq!(refusal(fixture, &create).as_deref(), Some("tx_conflict"));
}

#[test]
fn a_backup_refuses_what_it_would_copy_in_part_and_restores_the_rest() {
    on_big_stack(|| {
        let fixture = Fixture::new();
        fixture
            .runtime
            .block_on(bounded(
                "row",
                insert_row_in(&fixture.db, "app", "main", "extra", "kept"),
            ))
            .expect("row");
        let ran = Cell::new(false);
        let snapshot = back_up(&fixture, || {
            assert_refused(&fixture);
            // A new table and a new repository are not refused.
            fixture.runtime.block_on(async {
                let db = &fixture.db;
                db.add_table("app", "main", "plain", false)
                    .await
                    .expect("create table");
                let factory = BoxRepoFactory::fjall_raw(fixture.workspace.join("repos/late"));
                db.add_repo("app", RepoConfig::new("late", factory))
                    .await
                    .expect("create repository");
            });
            ran.set(true);
        });
        assert!(ran.get());

        let (report, db) = restore_and_boot(&fixture, &snapshot);
        // The new table is there and empty; the new repository is left out.
        assert_eq!(rows(&fixture, &db, "app", "main", "extra"), ["kept"]);
        assert!(rows(&fixture, &db, "app", "main", "plain").is_empty());
        let app = db.get_db("app").expect("app");
        assert!(!app.has_table("main", "typed"));
        assert!(!app.has_repo("late"));
        assert!(report
            .excluded_repositories
            .contains(&"app/late".to_string()));
        drop(app);
        drop(db);
        drop(fixture);
    })
    .expect("test thread");
}
