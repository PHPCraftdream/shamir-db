//! The carrier register is keyed by the producing op, never by payload shape.
//!
//! Every assertion here is about one PRODUCER: two families that emit the
//! byte-identical `{"subscriptions": [row...]}` envelope must land in different
//! carriers, and a data read whose rows carry that same key must land in none.

use shamir_query_builder::ddl;
use shamir_query_types::admin::types::schema_migration::{
    SchemaMigrationAdminOp, SchemaMigrationApplyRequest, SchemaMigrationMetadata,
    SchemaMigrationPlanRequest, SchemaMigrationPredecessor, SchemaMigrationStatusRequest,
    SchemaMigrationSubmission, SchemaMigrationTarget,
};
use shamir_query_types::batch::BatchOp;
use shamir_query_types::read::ReplyTypeId;

use super::super::{reply_carrier, AdminReplyCarrier};

fn target() -> SchemaMigrationTarget {
    SchemaMigrationTarget {
        database_identity: shamir_types::types::record_id::RecordId([7; 16]),
    }
}

fn predecessor() -> SchemaMigrationPredecessor {
    SchemaMigrationPredecessor {
        migration_id: None,
        ordinal: 0,
        checksum: [0; 32],
    }
}

fn metadata() -> SchemaMigrationMetadata {
    SchemaMigrationMetadata {
        id: "m1".to_string(),
        ordinal: 1,
        display_name: "m1".to_string(),
        canonical_version: 1,
    }
}

/// The live status family is the one registered slot this wrapper builds.
#[test]
fn status_family_is_the_live_typed_record() {
    assert_eq!(
        reply_carrier(&ddl::replication_status()),
        AdminReplyCarrier::TypedRecord(ReplyTypeId::SeedRepositoryStatusLive)
    );
}

/// `list_subscriptions` / `list_publications` and `replication_status` emit
/// the SAME outer `subscriptions` envelope key; the list families carry their
/// OWN ids (11/12) and can never become the status slot (8).
#[test]
fn list_families_carry_their_own_ids_although_they_share_the_status_envelope() {
    assert_eq!(
        reply_carrier(&ddl::list_subscriptions()),
        AdminReplyCarrier::TypedRecord(ReplyTypeId::ListSubscriptions)
    );
    assert_eq!(
        reply_carrier(&ddl::list_publications()),
        AdminReplyCarrier::TypedRecord(ReplyTypeId::ListPublications)
    );
}

/// Every newly classified op family lands in its own registered carrier:
/// repo receipts (15), the access tree (16), function/validator receipts
/// (17), the buffer-config trio (20) and the directory list family (26 id).
#[test]
fn newly_typed_families_classify_to_their_own_ids() {
    let buffer_config = shamir_query_types::admin::BufferConfigDto {
        max_bytes: 1,
        max_entries: 1,
        ttl_ms: None,
        flush_interval_ms: 1,
        flush_batch_size: 1,
    };
    let expected: Vec<(BatchOp, ReplyTypeId)> = vec![
        (ddl::describe_repo("main").build(), ReplyTypeId::RepoReceipt),
        (ddl::alter_repo("main").build(), ReplyTypeId::RepoReceipt),
        (ddl::access_tree().build(), ReplyTypeId::AccessTree),
        (
            ddl::describe_function("f"),
            ReplyTypeId::FunctionValidatorReceipt,
        ),
        (
            ddl::list_validators("t").build(),
            ReplyTypeId::FunctionValidatorReceipt,
        ),
        (
            ddl::get_buffer_config("t").build(),
            ReplyTypeId::BufferConfig,
        ),
        (
            ddl::set_buffer_config("t", buffer_config.clone()).build(),
            ReplyTypeId::BufferConfig,
        ),
        (
            ddl::alter_buffer_config("t", Default::default()).build(),
            ReplyTypeId::BufferConfig,
        ),
        (ddl::list_users(), ReplyTypeId::ListDirectory),
        (ddl::list_functions().build(), ReplyTypeId::ListDirectory),
        (ddl::list_all_validators(), ReplyTypeId::ListDirectory),
        (
            ddl::list_function_folders().build(),
            ReplyTypeId::ListDirectory,
        ),
        (
            ddl::chmod(ddl::res::table("db", "main", "t"), 0o750)
                .hmac("test-hmac")
                .build()
                .expect("build chmod"),
            ReplyTypeId::AccessTree,
        ),
        (
            ddl::chown(ddl::res::table("db", "main", "t"), 7)
                .hmac("test-hmac")
                .build()
                .expect("build chown"),
            ReplyTypeId::AccessTree,
        ),
        (
            ddl::chgrp(ddl::res::table("db", "main", "t"), Some(3))
                .hmac("test-hmac")
                .build()
                .expect("build chgrp"),
            ReplyTypeId::AccessTree,
        ),
        (
            ddl::start_backup("/backups".to_string()),
            ReplyTypeId::BackupReceipt,
        ),
        (ddl::backup_status(), ReplyTypeId::BackupReceipt),
        (ddl::cancel_backup(), ReplyTypeId::BackupReceipt),
    ];
    for (op, id) in expected {
        assert_eq!(
            reply_carrier(&op),
            AdminReplyCarrier::TypedRecord(id),
            "op {op:?} must classify to its own id {id:?}"
        );
    }
}

/// Data whose rows carry a `subscriptions` field is row data: a read of the
/// very table the status family reports from is not a protocol slot.
#[test]
fn a_data_read_of_the_same_table_is_never_a_slot() {
    let read = BatchOp::Read(crate::query::read::ReadQuery::new("subscriptions"));
    assert_eq!(reply_carrier(&read), AdminReplyCarrier::NoSlot);
}

/// Changes-since and the three application-schema arms keep their registered
/// ids (4, 5, 6, 7) and never borrow another family's.
#[test]
fn registered_families_keep_their_own_ids() {
    assert_eq!(
        reply_carrier(&ddl::changes_since(7).build()),
        AdminReplyCarrier::TypedRecord(ReplyTypeId::ChangesSinceResponseDeferred)
    );
    let status = BatchOp::ApplicationSchema(SchemaMigrationAdminOp::ApplicationSchemaStatus(
        SchemaMigrationStatusRequest {
            protocol_version: 1,
            target: target(),
        },
    ));
    assert_eq!(
        reply_carrier(&status),
        AdminReplyCarrier::TypedRecord(ReplyTypeId::SchemaMigrationStatusResultDeferred)
    );
    let plan = BatchOp::ApplicationSchema(SchemaMigrationAdminOp::ApplicationSchemaPlan(
        SchemaMigrationPlanRequest {
            protocol_version: 1,
            target: target(),
            expected_predecessor: predecessor(),
            migrations: Vec::new(),
        },
    ));
    assert_eq!(
        reply_carrier(&plan),
        AdminReplyCarrier::TypedRecord(ReplyTypeId::SchemaMigrationPlanResultDeferred)
    );
    let apply = BatchOp::ApplicationSchema(
        SchemaMigrationAdminOp::ApplyApplicationSchemaMigration(SchemaMigrationApplyRequest {
            protocol_version: 1,
            target: target(),
            expected_predecessor: predecessor(),
            expected_fence_generation: 0,
            migration: SchemaMigrationSubmission {
                metadata: metadata(),
                function_dependencies: Vec::new(),
                operations: Vec::new(),
                checksum: [0; 32],
            },
        }),
    );
    assert_eq!(
        reply_carrier(&apply),
        AdminReplyCarrier::TypedRecord(ReplyTypeId::SchemaMigrationApplyResultDeferred)
    );
}

/// No classification ever yields a reserved id (3, 14, 19).
#[test]
fn no_classification_yields_a_reserved_id() {
    let ops = [
        ddl::replication_status(),
        ddl::list_subscriptions(),
        ddl::list_publications(),
        ddl::changes_since(7).build(),
        ddl::describe_repo("main").build(),
        ddl::alter_repo("main").build(),
        ddl::access_tree().build(),
        ddl::describe_function("f"),
        ddl::list_validators("t").build(),
        ddl::get_buffer_config("t").build(),
        ddl::set_buffer_config(
            "t",
            shamir_query_types::admin::BufferConfigDto {
                max_bytes: 1,
                max_entries: 1,
                ttl_ms: None,
                flush_interval_ms: 1,
                flush_batch_size: 1,
            },
        )
        .build(),
        ddl::alter_buffer_config("t", Default::default()).build(),
        ddl::list_users(),
        ddl::list_functions().build(),
        ddl::list_all_validators(),
        ddl::list_function_folders().build(),
        ddl::chmod(ddl::res::table("db", "main", "t"), 0o750)
            .hmac("test-hmac")
            .build()
            .expect("build chmod"),
        ddl::chown(ddl::res::table("db", "main", "t"), 7)
            .hmac("test-hmac")
            .build()
            .expect("build chown"),
        ddl::chgrp(ddl::res::table("db", "main", "t"), Some(3))
            .hmac("test-hmac")
            .build()
            .expect("build chgrp"),
        ddl::start_backup("/backups".to_string()),
        ddl::backup_status(),
        ddl::cancel_backup(),
        BatchOp::Read(crate::query::read::ReadQuery::new("subscriptions")),
    ];
    for op in ops {
        if let AdminReplyCarrier::TypedRecord(id) = reply_carrier(&op) {
            assert_ne!(
                id,
                ReplyTypeId::SeedRepositoryStatusReserved,
                "the reserved id 3 must never be a reply carrier (op {op:?})"
            );
            assert_ne!(
                id,
                ReplyTypeId::TableIndexDdlReceipt,
                "the reserved id 14 must never be a reply carrier (op {op:?})"
            );
            assert_ne!(
                id,
                ReplyTypeId::RetentionReceipt,
                "the reserved id 19 must never be a reply carrier (op {op:?})"
            );
        }
    }
}
