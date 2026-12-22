//! The closed numeric fault-code namespace (FK1 §15): every canonical
//! `WireFaultCode` label and every documented legacy alias maps one-to-one
//! onto its own code, unknown labels keep the fixed safe `InvalidRequest`
//! fallback, and the reverse rendering (`db_fault_label`) round-trips.

use shamir_db::query::batch::BatchError;
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::wire::{DbResponse, WireFault, WireFaultCode};

use crate::db_handler::{db_error_response, db_fault_label, db_fault_parts, fault_code};

/// The entire closed `WireFaultCode` namespace: numeric id, canonical label,
/// and the code both must agree on.
const CLOSED_SET: [(u64, &str, WireFaultCode); 98] = [
    (0, "invalid_request", WireFaultCode::InvalidRequest),
    (1, "unknown_field_id", WireFaultCode::UnknownFieldId),
    (2, "dictionary_mismatch", WireFaultCode::DictionaryMismatch),
    (3, "access_denied", WireFaultCode::AccessDenied),
    (
        4,
        "interner_quota_exceeded",
        WireFaultCode::InternerQuotaExceeded,
    ),
    (5, "bad_slot", WireFaultCode::BadSlot),
    (6, "validation", WireFaultCode::Validation),
    (7, "unique_violation", WireFaultCode::UniqueViolation),
    (8, "fk_violation", WireFaultCode::FkViolation),
    (
        9,
        "unsupported_operation",
        WireFaultCode::UnsupportedOperation,
    ),
    (10, "internal", WireFaultCode::Internal),
    (11, "conflicting_binding", WireFaultCode::ConflictingBinding),
    (12, "missing_binding", WireFaultCode::MissingBinding),
    (13, "ambiguous_output", WireFaultCode::AmbiguousOutput),
    (14, "wal_durability", WireFaultCode::WalDurability),
    (15, "tx_conflict", WireFaultCode::TxConflict),
    (16, "version_conflict", WireFaultCode::VersionConflict),
    (17, "wal_requires_reopen", WireFaultCode::WalRequiresReopen),
    (18, "wal_outcome_unknown", WireFaultCode::WalOutcomeUnknown),
    (
        19,
        "wal_retention_exceeded",
        WireFaultCode::WalRetentionExceeded,
    ),
    (
        20,
        "commit_admission_refused",
        WireFaultCode::CommitAdmissionRefused,
    ),
    (21, "cancelled", WireFaultCode::Cancelled),
    (22, "table_migrating", WireFaultCode::MigrationFrozen),
    (
        23,
        "call_in_tx_not_supported",
        WireFaultCode::CallInTxNotSupported,
    ),
    (24, "unbound_param", WireFaultCode::UnboundParam),
    (25, "tx_expired", WireFaultCode::TxExpired),
    (26, "skip_aborted", WireFaultCode::SkipAborted),
    (27, "as_of_future_version", WireFaultCode::AsOfFutureVersion),
    (
        28,
        "as_of_reopen_required",
        WireFaultCode::AsOfReopenRequired,
    ),
    (
        29,
        "visibility_future_version",
        WireFaultCode::VisibilityFutureVersion,
    ),
    (
        30,
        "visibility_wait_invalid",
        WireFaultCode::VisibilityWaitInvalid,
    ),
    (
        31,
        "write_committed_visibility_pending",
        WireFaultCode::WriteCommittedVisibilityPending,
    ),
    (32, "resync_required", WireFaultCode::ResyncRequired),
    (
        33,
        "as_of_visibility_timeout",
        WireFaultCode::AsOfVisibilityTimeout,
    ),
    (34, "cursor_expired", WireFaultCode::CursorExpired),
    (
        35,
        "cursor_limit_exceeded",
        WireFaultCode::CursorLimitExceeded,
    ),
    (
        36,
        "cursor_page_too_large",
        WireFaultCode::CursorPageTooLarge,
    ),
    (
        37,
        "cursor_temporal_not_supported",
        WireFaultCode::CursorTemporalNotSupported,
    ),
    (38, "unknown_db", WireFaultCode::UnknownDb),
    (39, "unknown_repo", WireFaultCode::UnknownRepo),
    (40, "unknown_table", WireFaultCode::UnknownTable),
    (41, "cursor_not_found", WireFaultCode::CursorNotFound),
    (42, "not_found", WireFaultCode::NotFound),
    (43, "exists", WireFaultCode::AlreadyExists),
    (44, "still_referenced", WireFaultCode::StillReferenced),
    (
        45,
        "online_export_not_found",
        WireFaultCode::OnlineExportNotFound,
    ),
    (
        46,
        "online_export_unavailable",
        WireFaultCode::OnlineExportUnavailable,
    ),
    (
        47,
        "online_export_already_running",
        WireFaultCode::OnlineExportAlreadyRunning,
    ),
    (
        48,
        "online_export_scope_unavailable",
        WireFaultCode::OnlineExportScopeUnavailable,
    ),
    (
        49,
        "backup_already_running",
        WireFaultCode::BackupAlreadyRunning,
    ),
    (50, "backup_unavailable", WireFaultCode::BackupUnavailable),
    (
        51,
        "migration_restart_required",
        WireFaultCode::MigrationRestartRequired,
    ),
    (
        52,
        "migration_state_changed",
        WireFaultCode::MigrationStateChanged,
    ),
    (
        53,
        "migration_residual_lag",
        WireFaultCode::MigrationResidualLag,
    ),
    (
        54,
        "replication_destination_bound",
        WireFaultCode::ReplicationDestinationBound,
    ),
    (
        55,
        "replication_destination_quarantined",
        WireFaultCode::ReplicationDestinationQuarantined,
    ),
    (
        56,
        "pending_creation_barrier",
        WireFaultCode::PendingCreationBarrier,
    ),
    (
        57,
        "index_drain_in_progress",
        WireFaultCode::IndexDrainInProgress,
    ),
    (
        58,
        "server_shutting_down",
        WireFaultCode::ServerShuttingDown,
    ),
    (59, "result_too_large", WireFaultCode::ResultTooLarge),
    (
        60,
        "schema_migration_in_progress",
        WireFaultCode::SchemaMigrationInProgress,
    ),
    (
        61,
        "schema_migration_in_doubt",
        WireFaultCode::SchemaMigrationInDoubt,
    ),
    (
        62,
        "schema_migration_checksum_mismatch",
        WireFaultCode::SchemaMigrationChecksumMismatch,
    ),
    (
        63,
        "schema_migration_gap",
        WireFaultCode::SchemaMigrationGap,
    ),
    (
        64,
        "schema_migration_predecessor_mismatch",
        WireFaultCode::SchemaMigrationPredecessorMismatch,
    ),
    (
        65,
        "schema_migration_follower_read_only",
        WireFaultCode::SchemaMigrationFollowerReadOnly,
    ),
    (
        66,
        "schema_migration_durability_unavailable",
        WireFaultCode::SchemaMigrationDurabilityUnavailable,
    ),
    (
        67,
        "schema_migration_postcondition_failed",
        WireFaultCode::SchemaMigrationPostconditionFailed,
    ),
    (
        68,
        "schema_migration_identity_mismatch",
        WireFaultCode::SchemaMigrationIdentityMismatch,
    ),
    (
        69,
        "schema_migration_operation_deferred",
        WireFaultCode::SchemaMigrationOperationDeferred,
    ),
    (70, "server_busy", WireFaultCode::ServerBusy),
    (71, "user_exists", WireFaultCode::UserExists),
    (72, "tx_not_found", WireFaultCode::TxNotFound),
    (73, "tx_too_large", WireFaultCode::TxTooLarge),
    (74, "tx_handle_conflict", WireFaultCode::TxHandleConflict),
    (75, "timeout", WireFaultCode::Timeout),
    (76, "lock_timeout", WireFaultCode::LockTimeout),
    (77, "read_only_replica", WireFaultCode::ReadOnlyReplica),
    (
        78,
        "online_backup_follower_read_only",
        WireFaultCode::OnlineBackupFollowerReadOnly,
    ),
    (79, "permission_denied", WireFaultCode::PermissionDenied),
    (80, "hmac_required", WireFaultCode::HmacRequired),
    (81, "hmac_mismatch", WireFaultCode::HmacMismatch),
    (82, "invalid_owner", WireFaultCode::InvalidOwner),
    (
        83,
        "backup_invalid_destination",
        WireFaultCode::BackupInvalidDestination,
    ),
    (84, "backup_io_error", WireFaultCode::BackupIoError),
    (85, "nesting_too_deep", WireFaultCode::NestingTooDeep),
    (86, "missing_required", WireFaultCode::MissingRequired),
    (87, "type_mismatch", WireFaultCode::TypeMismatch),
    (88, "out_of_range", WireFaultCode::OutOfRange),
    (89, "not_in_enum", WireFaultCode::NotInEnum),
    (90, "wrong_length", WireFaultCode::WrongLength),
    (91, "too_short", WireFaultCode::TooShort),
    (92, "too_long", WireFaultCode::TooLong),
    (93, "null_not_allowed", WireFaultCode::NullNotAllowed),
    (94, "bad_format", WireFaultCode::BadFormat),
    (95, "compare_violation", WireFaultCode::CompareViolation),
    (96, "fk_requires_index", WireFaultCode::FkRequiresIndex),
    (
        97,
        "unique_requires_index",
        WireFaultCode::UniqueRequiresIndex,
    ),
];

/// Production labels that are legacy aliases of a canonical code.
const ALIASES: &[(&str, WireFaultCode)] = &[
    ("auth_failed", WireFaultCode::AccessDenied),
    ("denied_repo", WireFaultCode::AccessDenied),
    ("tx_forbidden", WireFaultCode::AccessDenied),
    ("bad_schema", WireFaultCode::Validation),
    ("malformed_marker", WireFaultCode::Validation),
    ("pagination_too_large", WireFaultCode::Validation),
    ("work_budget_exceeded", WireFaultCode::Validation),
    ("too_many_iterations", WireFaultCode::Validation),
    ("limits", WireFaultCode::Validation),
    ("invalid_page_size", WireFaultCode::Validation),
    ("fk_restrict", WireFaultCode::FkViolation),
    ("fk_actions", WireFaultCode::FkViolation),
    ("fk_on_update", WireFaultCode::FkViolation),
    ("fk_cascade_depth", WireFaultCode::FkViolation),
    ("set_null_requires_nullable", WireFaultCode::FkViolation),
    ("not_supported", WireFaultCode::UnsupportedOperation),
    (
        "online_export_not_configured",
        WireFaultCode::UnsupportedOperation,
    ),
    (
        "atomic_batch_unsupported",
        WireFaultCode::UnsupportedOperation,
    ),
    (
        "multi_repo_subscriptions_not_supported",
        WireFaultCode::UnsupportedOperation,
    ),
    (
        "subscription_filter_unsupported_operator",
        WireFaultCode::UnsupportedOperation,
    ),
    (
        "fk_nested_path_write_unsupported",
        WireFaultCode::UnsupportedOperation,
    ),
    (
        "fk_update_unsupported_new_value",
        WireFaultCode::UnsupportedOperation,
    ),
    (
        "tx_cross_repo_not_supported",
        WireFaultCode::UnsupportedOperation,
    ),
    (
        "cursor_with_version_not_supported",
        WireFaultCode::UnsupportedOperation,
    ),
    ("internal_error", WireFaultCode::Internal),
    ("encode_error", WireFaultCode::Internal),
    ("repo_requires_reopen", WireFaultCode::WalRequiresReopen),
    (
        "nested_tx_not_supported",
        WireFaultCode::CallInTxNotSupported,
    ),
    (
        "unique_retry_visibility_wait_timeout",
        WireFaultCode::AsOfVisibilityTimeout,
    ),
    // M1.2 legacy labels that fold onto existing codes (never InvalidRequest).
    ("already_exists", WireFaultCode::AlreadyExists),
    ("index_not_found", WireFaultCode::NotFound),
    ("drop_refused_bound", WireFaultCode::StillReferenced),
    (
        "nested_path_transform_not_supported",
        WireFaultCode::UnsupportedOperation,
    ),
    (
        "self_referential_cascade_not_supported",
        WireFaultCode::UnsupportedOperation,
    ),
    ("table_not_found", WireFaultCode::UnknownTable),
    ("export_scope_denied", WireFaultCode::AccessDenied),
    ("online_export_invalid_scope", WireFaultCode::Validation),
    ("online_export_invalid_form", WireFaultCode::Validation),
    ("binding_destination_mismatch", WireFaultCode::Validation),
    (
        "online_export_unsupported",
        WireFaultCode::UnsupportedOperation,
    ),
    ("unsupported_field", WireFaultCode::UnsupportedOperation),
    (
        "experimental_feature_disabled",
        WireFaultCode::UnsupportedOperation,
    ),
    ("persist_failed", WireFaultCode::Internal),
    ("cascade_drop_failed", WireFaultCode::Internal),
    ("migration_start_error", WireFaultCode::Internal),
    ("migration_cutover_error", WireFaultCode::Internal),
    ("subscription_catalogue_invalid", WireFaultCode::Internal),
    ("seed_upstream_unavailable", WireFaultCode::Internal),
    ("reopen_required", WireFaultCode::WalRequiresReopen),
    (
        "ephemeral_backend_requires_completed_reseed",
        WireFaultCode::ResyncRequired,
    ),
    ("seed_incomplete_install", WireFaultCode::ResyncRequired),
    ("seed_source_regression", WireFaultCode::ResyncRequired),
    ("seed_ordinary_repository", WireFaultCode::Validation),
    ("seed_wrong_scope", WireFaultCode::Validation),
    ("seed_wrong_publication", WireFaultCode::Validation),
    ("seed_missing_identity", WireFaultCode::Validation),
    ("seed_wrong_identity", WireFaultCode::Validation),
    ("seed_wrong_history_epoch", WireFaultCode::Validation),
    ("seed_wrong_schema", WireFaultCode::Validation),
    ("seed_horizon_above_bookmark", WireFaultCode::Validation),
    ("seed_bookmark_overflow", WireFaultCode::Validation),
    ("seed_competing_owner", WireFaultCode::ConflictingBinding),
    (
        "seed_conflicting_binding",
        WireFaultCode::ConflictingBinding,
    ),
];

#[test]
fn closed_set_is_total_one_to_one_and_round_trips() {
    assert_eq!(CLOSED_SET.len(), WireFaultCode::all().count());
    for (id, label, code) in CLOSED_SET {
        assert_eq!(code as u64, id, "code {label:?} numbered {id}");
        assert_eq!(WireFaultCode::from_number(id), Some(code));
        assert_eq!(code.label(), label, "canonical label of id {id}");
        assert_eq!(
            fault_code(label),
            code,
            "canonical label {label:?} must keep its own code {id}"
        );
    }
    let mut labels: Vec<&str> = CLOSED_SET.iter().map(|(_, label, _)| *label).collect();
    labels.sort_unstable();
    labels.dedup();
    assert_eq!(
        labels.len(),
        CLOSED_SET.len(),
        "canonical labels must be pairwise distinct"
    );
}

#[test]
fn rendered_label_round_trips_every_code() {
    for (_, _, code) in CLOSED_SET {
        let fault = WireFault::code(code);
        let rendered = db_fault_label(&fault);
        assert_eq!(
            fault_code(&rendered),
            code,
            "rendered label {rendered:?} of {code:?} lost its code"
        );
        let (part_code, part_message) = db_fault_parts(&fault);
        assert_eq!(part_code, rendered);
        assert_eq!(part_message, rendered);
    }
}

/// Every schema-migration server label has its own code, and the code renders
/// back as that label.
#[test]
fn schema_migration_labels_map_to_their_own_code_and_back() {
    let rows: Vec<_> = CLOSED_SET
        .iter()
        .filter(|(_, label, _)| label.starts_with("schema_migration_"))
        .collect();
    assert_eq!(rows.len(), 10);
    for &&(_, label, code) in &rows {
        assert_eq!(fault_code(label), code);
        assert_eq!(db_fault_label(&WireFault::code(code)), label);
    }
}

/// The cooperative execution deadline is the server's timeout refusal.
#[test]
fn execution_deadline_reaches_the_wire_as_timeout() {
    let error = BatchError::ExecutionTimedOut { budget_secs: 1 };
    let DbResponse::Error { fault } = crate::db_handler::cursor_handlers::error_response(&error)
    else {
        panic!("error_response must build an Error response");
    };
    assert_eq!(fault.code, WireFaultCode::Timeout);
}

#[test]
fn every_legacy_alias_maps_to_its_dedicated_code() {
    for &(label, expected) in ALIASES {
        assert_eq!(
            fault_code(label),
            expected,
            "alias {label:?} must land on {expected:?}, not the generic fallback"
        );
        assert_ne!(expected, WireFaultCode::InvalidRequest);
    }
}

#[test]
fn unknown_and_unclassified_labels_keep_the_generic_fallback() {
    for label in [
        "",
        "query",
        "totally_unknown_future_label",
        "unknown_repo_scope",
        "batch_table_ref",
        "tx_wrong_repo",
        "unsupported_query_version",
    ] {
        assert_eq!(
            fault_code(label),
            WireFaultCode::InvalidRequest,
            "unclassified {label:?} must stay on the safe fallback"
        );
    }
}

macro_rules! newly_separated_label_reaches_handler {
    ($case:ident, $label:expr, $expected:expr) => {
        #[test]
        fn $case() {
            let label = $label;
            let expected = $expected;

            // The real rendering function: label -> wire fault response.
            let response = db_error_response(label, "server-owned cause");
            let DbResponse::Error { fault } = &response else {
                panic!("db_error_response must build an Error response");
            };
            assert_eq!(
                fault.code, expected,
                "label {label:?} must render its dedicated code"
            );
            assert_eq!(fault.grammar_member, None);

            // The same fault survives the numeric wire codec unchanged.
            let bytes = wire_encode(&response).expect("encode fault response");
            let decoded: DbResponse = wire_decode(&bytes).expect("decode fault response");
            assert!(
                matches!(&decoded, DbResponse::Error { fault } if fault.code == expected),
                "decoded wire fault of {label:?} must carry {expected:?}, got {decoded:?}"
            );

            // The real handler classification path: BatchError -> error_code
            // -> db_error_response.
            let batch_err = BatchError::QueryError {
                alias: "q".into(),
                message: "server-owned cause".into(),
                code: Some(label.to_string()),
            };
            let DbResponse::Error { fault: via_handler } =
                crate::db_handler::cursor_handlers::error_response(&batch_err)
            else {
                panic!("error_response must build an Error response");
            };
            assert_eq!(
                via_handler.code, expected,
                "BatchError code {label:?} must reach the wire as {expected:?}"
            );
        }
    };
}

newly_separated_label_reaches_handler!(
    version_conflict_reaches_handler,
    "version_conflict",
    WireFaultCode::VersionConflict
);
newly_separated_label_reaches_handler!(
    tx_conflict_reaches_handler,
    "tx_conflict",
    WireFaultCode::TxConflict
);
newly_separated_label_reaches_handler!(
    unsupported_operation_reaches_handler,
    "unsupported_operation",
    WireFaultCode::UnsupportedOperation
);
newly_separated_label_reaches_handler!(
    wal_durability_reaches_handler,
    "wal_durability",
    WireFaultCode::WalDurability
);
newly_separated_label_reaches_handler!(
    repo_requires_reopen_reaches_handler,
    "repo_requires_reopen",
    WireFaultCode::WalRequiresReopen
);
newly_separated_label_reaches_handler!(
    wal_requires_reopen_reaches_handler,
    "wal_requires_reopen",
    WireFaultCode::WalRequiresReopen
);
newly_separated_label_reaches_handler!(
    wal_outcome_unknown_reaches_handler,
    "wal_outcome_unknown",
    WireFaultCode::WalOutcomeUnknown
);
newly_separated_label_reaches_handler!(
    wal_retention_exceeded_reaches_handler,
    "wal_retention_exceeded",
    WireFaultCode::WalRetentionExceeded
);
newly_separated_label_reaches_handler!(
    commit_admission_refused_reaches_handler,
    "commit_admission_refused",
    WireFaultCode::CommitAdmissionRefused
);
newly_separated_label_reaches_handler!(
    tx_expired_reaches_handler,
    "tx_expired",
    WireFaultCode::TxExpired
);
newly_separated_label_reaches_handler!(
    skip_aborted_reaches_handler,
    "skip_aborted",
    WireFaultCode::SkipAborted
);
newly_separated_label_reaches_handler!(
    unbound_param_reaches_handler,
    "unbound_param",
    WireFaultCode::UnboundParam
);
newly_separated_label_reaches_handler!(
    nested_tx_not_supported_reaches_handler,
    "nested_tx_not_supported",
    WireFaultCode::CallInTxNotSupported
);
newly_separated_label_reaches_handler!(
    table_migrating_reaches_handler,
    "table_migrating",
    WireFaultCode::MigrationFrozen
);
newly_separated_label_reaches_handler!(
    schema_migration_in_progress_reaches_handler,
    "schema_migration_in_progress",
    WireFaultCode::SchemaMigrationInProgress
);
newly_separated_label_reaches_handler!(
    schema_migration_in_doubt_reaches_handler,
    "schema_migration_in_doubt",
    WireFaultCode::SchemaMigrationInDoubt
);
newly_separated_label_reaches_handler!(
    schema_migration_checksum_mismatch_reaches_handler,
    "schema_migration_checksum_mismatch",
    WireFaultCode::SchemaMigrationChecksumMismatch
);
newly_separated_label_reaches_handler!(
    schema_migration_gap_reaches_handler,
    "schema_migration_gap",
    WireFaultCode::SchemaMigrationGap
);
newly_separated_label_reaches_handler!(
    schema_migration_predecessor_mismatch_reaches_handler,
    "schema_migration_predecessor_mismatch",
    WireFaultCode::SchemaMigrationPredecessorMismatch
);
newly_separated_label_reaches_handler!(
    schema_migration_follower_read_only_reaches_handler,
    "schema_migration_follower_read_only",
    WireFaultCode::SchemaMigrationFollowerReadOnly
);
newly_separated_label_reaches_handler!(
    schema_migration_durability_unavailable_reaches_handler,
    "schema_migration_durability_unavailable",
    WireFaultCode::SchemaMigrationDurabilityUnavailable
);
newly_separated_label_reaches_handler!(
    schema_migration_postcondition_failed_reaches_handler,
    "schema_migration_postcondition_failed",
    WireFaultCode::SchemaMigrationPostconditionFailed
);
newly_separated_label_reaches_handler!(
    schema_migration_identity_mismatch_reaches_handler,
    "schema_migration_identity_mismatch",
    WireFaultCode::SchemaMigrationIdentityMismatch
);
newly_separated_label_reaches_handler!(
    schema_migration_operation_deferred_reaches_handler,
    "schema_migration_operation_deferred",
    WireFaultCode::SchemaMigrationOperationDeferred
);
newly_separated_label_reaches_handler!(
    fk_restrict_reaches_handler,
    "fk_restrict",
    WireFaultCode::FkViolation
);
newly_separated_label_reaches_handler!(
    fk_actions_reaches_handler,
    "fk_actions",
    WireFaultCode::FkViolation
);
newly_separated_label_reaches_handler!(
    fk_on_update_reaches_handler,
    "fk_on_update",
    WireFaultCode::FkViolation
);
newly_separated_label_reaches_handler!(
    fk_cascade_depth_reaches_handler,
    "fk_cascade_depth",
    WireFaultCode::FkViolation
);
newly_separated_label_reaches_handler!(
    set_null_requires_nullable_reaches_handler,
    "set_null_requires_nullable",
    WireFaultCode::FkViolation
);
newly_separated_label_reaches_handler!(
    bad_schema_reaches_handler,
    "bad_schema",
    WireFaultCode::Validation
);
newly_separated_label_reaches_handler!(
    fk_requires_index_reaches_handler,
    "fk_requires_index",
    WireFaultCode::FkRequiresIndex
);
newly_separated_label_reaches_handler!(
    malformed_marker_reaches_handler,
    "malformed_marker",
    WireFaultCode::Validation
);
newly_separated_label_reaches_handler!(
    atomic_batch_unsupported_reaches_handler,
    "atomic_batch_unsupported",
    WireFaultCode::UnsupportedOperation
);
newly_separated_label_reaches_handler!(
    multi_repo_subscriptions_not_supported_reaches_handler,
    "multi_repo_subscriptions_not_supported",
    WireFaultCode::UnsupportedOperation
);
newly_separated_label_reaches_handler!(
    subscription_filter_unsupported_operator_reaches_handler,
    "subscription_filter_unsupported_operator",
    WireFaultCode::UnsupportedOperation
);
newly_separated_label_reaches_handler!(
    fk_nested_path_write_unsupported_reaches_handler,
    "fk_nested_path_write_unsupported",
    WireFaultCode::UnsupportedOperation
);
newly_separated_label_reaches_handler!(
    fk_update_unsupported_new_value_reaches_handler,
    "fk_update_unsupported_new_value",
    WireFaultCode::UnsupportedOperation
);
newly_separated_label_reaches_handler!(
    unique_retry_visibility_wait_timeout_reaches_handler,
    "unique_retry_visibility_wait_timeout",
    WireFaultCode::AsOfVisibilityTimeout
);

#[test]
fn newly_separated_label_keeps_the_grammar_member_hint() {
    let DbResponse::Error { fault } =
        db_error_response("version_conflict", "refused: member 7 malformed")
    else {
        panic!("expected an Error response");
    };
    assert_eq!(fault.code, WireFaultCode::VersionConflict);
    assert_eq!(fault.grammar_member, Some(7));
    let (code, message) = db_fault_parts(&fault);
    assert_eq!(code, "version_conflict");
    assert!(message.contains("member 7"), "{message}");
}

/// M1.2 disposition: EVERY legacy label of the extended closed set lands on
/// its decided code — including folds onto existing codes (Internal,
/// Validation, AccessDenied, UnsupportedOperation, ResyncRequired,
/// WalRequiresReopen, ConflictingBinding) and the explicitly decided
/// InvalidRequest refusals (`unknown_repo_scope`, `batch_table_ref`).
#[test]
fn m1_2_legacy_labels_map_to_their_decided_codes() {
    const V: WireFaultCode = WireFaultCode::Validation;
    const I: WireFaultCode = WireFaultCode::Internal;
    const UO: WireFaultCode = WireFaultCode::UnsupportedOperation;
    const RESYNC: WireFaultCode = WireFaultCode::ResyncRequired;
    const SEED_V: [(&str, WireFaultCode); 8] = [
        ("seed_ordinary_repository", V),
        ("seed_wrong_scope", V),
        ("seed_wrong_publication", V),
        ("seed_missing_identity", V),
        ("seed_wrong_identity", V),
        ("seed_wrong_history_epoch", V),
        ("seed_wrong_schema", V),
        ("seed_horizon_above_bookmark", V),
    ];
    let mut cases: Vec<(&str, WireFaultCode)> = vec![
        // Dedicated codes 38-59 and their canonical labels.
        ("unknown_db", WireFaultCode::UnknownDb),
        ("unknown_repo", WireFaultCode::UnknownRepo),
        ("unknown_table", WireFaultCode::UnknownTable),
        ("table_not_found", WireFaultCode::UnknownTable),
        ("not_found", WireFaultCode::NotFound),
        ("exists", WireFaultCode::AlreadyExists),
        ("already_exists", WireFaultCode::AlreadyExists),
        ("still_referenced", WireFaultCode::StillReferenced),
        ("cursor_not_found", WireFaultCode::CursorNotFound),
        ("result_too_large", WireFaultCode::ResultTooLarge),
        (
            "online_export_not_found",
            WireFaultCode::OnlineExportNotFound,
        ),
        (
            "online_export_unavailable",
            WireFaultCode::OnlineExportUnavailable,
        ),
        (
            "online_export_already_running",
            WireFaultCode::OnlineExportAlreadyRunning,
        ),
        (
            "online_export_scope_unavailable",
            WireFaultCode::OnlineExportScopeUnavailable,
        ),
        (
            "backup_already_running",
            WireFaultCode::BackupAlreadyRunning,
        ),
        ("backup_unavailable", WireFaultCode::BackupUnavailable),
        (
            "migration_restart_required",
            WireFaultCode::MigrationRestartRequired,
        ),
        (
            "migration_state_changed",
            WireFaultCode::MigrationStateChanged,
        ),
        (
            "migration_residual_lag",
            WireFaultCode::MigrationResidualLag,
        ),
        (
            "replication_destination_bound",
            WireFaultCode::ReplicationDestinationBound,
        ),
        (
            "replication_destination_quarantined",
            WireFaultCode::ReplicationDestinationQuarantined,
        ),
        (
            "pending_creation_barrier",
            WireFaultCode::PendingCreationBarrier,
        ),
        (
            "index_drain_in_progress",
            WireFaultCode::IndexDrainInProgress,
        ),
        ("server_shutting_down", WireFaultCode::ServerShuttingDown),
        // Folds onto existing codes.
        ("persist_failed", I),
        ("cascade_drop_failed", I),
        ("migration_start_error", I),
        ("migration_cutover_error", I),
        ("subscription_catalogue_invalid", I),
        ("seed_upstream_unavailable", I),
        ("unsupported_field", UO),
        ("experimental_feature_disabled", UO),
        ("online_export_unsupported", UO),
        ("online_export_not_configured", UO),
        ("atomic_batch_unsupported", UO),
        ("export_scope_denied", WireFaultCode::AccessDenied),
        ("online_export_invalid_scope", V),
        ("online_export_invalid_form", V),
        ("binding_destination_mismatch", V),
        ("ephemeral_backend_requires_completed_reseed", RESYNC),
        ("resync_required", RESYNC),
        ("seed_incomplete_install", RESYNC),
        ("seed_source_regression", RESYNC),
        ("reopen_required", WireFaultCode::WalRequiresReopen),
        ("repo_requires_reopen", WireFaultCode::WalRequiresReopen),
        ("seed_competing_owner", WireFaultCode::ConflictingBinding),
        (
            "seed_conflicting_binding",
            WireFaultCode::ConflictingBinding,
        ),
        ("seed_bookmark_overflow", V),
        // Explicitly decided generic refusals (same as the fallback).
        ("unknown_repo_scope", WireFaultCode::InvalidRequest),
        ("batch_table_ref", WireFaultCode::InvalidRequest),
    ];
    cases.extend_from_slice(&SEED_V);
    for (label, expected) in cases {
        assert_eq!(
            fault_code(label),
            expected,
            "legacy label {label:?} must land on its decided code"
        );
        let response = db_error_response(label, "server-owned cause");
        let DbResponse::Error { fault } = &response else {
            panic!("db_error_response({label:?}) must build an Error response");
        };
        assert_eq!(fault.code, expected, "wire code of {label:?}");
        // A clean label fault carries no decoder member and no string/text
        // member (WireFault has none; only structured numeric/repo/path).
        assert_eq!(
            fault.grammar_member, None,
            "no grammar member for {label:?}"
        );
        assert_eq!(fault.repo, None, "no repo member for {label:?}");
        assert_eq!(fault.path, None, "no path member for {label:?}");
        let decoded: DbResponse =
            wire_decode(&wire_encode(&response).expect("encode")).expect("decode");
        assert!(
            matches!(&decoded, DbResponse::Error { fault } if fault.code == expected),
            "round-trip of {label:?} must keep {expected:?}, got {decoded:?}"
        );
    }
}

/// The 22 newly dedicated labels plus the `exists` / `already_exists` /
/// `table_not_found` aliases must survive the full handler classification
/// path (`BatchError` code -> `error_code` -> `db_error_response`).
#[test]
fn newly_dedicated_labels_reach_the_handler_classification() {
    for (label, expected) in [
        ("unknown_db", WireFaultCode::UnknownDb),
        ("unknown_repo", WireFaultCode::UnknownRepo),
        ("unknown_table", WireFaultCode::UnknownTable),
        ("table_not_found", WireFaultCode::UnknownTable),
        ("cursor_not_found", WireFaultCode::CursorNotFound),
        ("not_found", WireFaultCode::NotFound),
        ("exists", WireFaultCode::AlreadyExists),
        ("already_exists", WireFaultCode::AlreadyExists),
        ("still_referenced", WireFaultCode::StillReferenced),
        (
            "online_export_not_found",
            WireFaultCode::OnlineExportNotFound,
        ),
        (
            "online_export_unavailable",
            WireFaultCode::OnlineExportUnavailable,
        ),
        (
            "online_export_already_running",
            WireFaultCode::OnlineExportAlreadyRunning,
        ),
        (
            "online_export_scope_unavailable",
            WireFaultCode::OnlineExportScopeUnavailable,
        ),
        (
            "backup_already_running",
            WireFaultCode::BackupAlreadyRunning,
        ),
        ("backup_unavailable", WireFaultCode::BackupUnavailable),
        (
            "migration_restart_required",
            WireFaultCode::MigrationRestartRequired,
        ),
        (
            "migration_state_changed",
            WireFaultCode::MigrationStateChanged,
        ),
        (
            "migration_residual_lag",
            WireFaultCode::MigrationResidualLag,
        ),
        (
            "replication_destination_bound",
            WireFaultCode::ReplicationDestinationBound,
        ),
        (
            "replication_destination_quarantined",
            WireFaultCode::ReplicationDestinationQuarantined,
        ),
        (
            "pending_creation_barrier",
            WireFaultCode::PendingCreationBarrier,
        ),
        (
            "index_drain_in_progress",
            WireFaultCode::IndexDrainInProgress,
        ),
        ("server_shutting_down", WireFaultCode::ServerShuttingDown),
        ("result_too_large", WireFaultCode::ResultTooLarge),
    ] {
        let batch_err = BatchError::QueryError {
            alias: "q".into(),
            message: "server-owned cause".into(),
            code: Some(label.to_string()),
        };
        let DbResponse::Error { fault } =
            crate::db_handler::cursor_handlers::error_response(&batch_err)
        else {
            panic!("error_response({label:?}) must build an Error response");
        };
        assert_eq!(
            fault.code, expected,
            "BatchError code {label:?} must reach the wire as {expected:?}"
        );
    }
}
