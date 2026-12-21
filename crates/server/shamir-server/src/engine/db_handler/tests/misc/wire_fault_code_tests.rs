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
const CLOSED_SET: [(u64, &str, WireFaultCode); 38] = [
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
];

/// Production labels that are legacy aliases of a canonical code.
const ALIASES: &[(&str, WireFaultCode)] = &[
    ("permission_denied", WireFaultCode::AccessDenied),
    ("auth_failed", WireFaultCode::AccessDenied),
    ("denied_repo", WireFaultCode::AccessDenied),
    ("hmac_required", WireFaultCode::AccessDenied),
    ("hmac_mismatch", WireFaultCode::AccessDenied),
    ("tx_forbidden", WireFaultCode::AccessDenied),
    ("read_only_replica", WireFaultCode::AccessDenied),
    ("bad_schema", WireFaultCode::Validation),
    ("fk_requires_index", WireFaultCode::Validation),
    ("malformed_marker", WireFaultCode::Validation),
    ("pagination_too_large", WireFaultCode::Validation),
    ("work_budget_exceeded", WireFaultCode::Validation),
    ("nesting_too_deep", WireFaultCode::Validation),
    ("too_many_iterations", WireFaultCode::Validation),
    ("limits", WireFaultCode::Validation),
    ("timeout", WireFaultCode::Validation),
    ("lock_timeout", WireFaultCode::Validation),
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
        "schema_migration_in_progress",
        WireFaultCode::MigrationFrozen,
    ),
    ("schema_migration_in_doubt", WireFaultCode::MigrationFrozen),
    (
        "schema_migration_checksum_mismatch",
        WireFaultCode::MigrationFrozen,
    ),
    ("schema_migration_gap", WireFaultCode::MigrationFrozen),
    (
        "schema_migration_predecessor_mismatch",
        WireFaultCode::MigrationFrozen,
    ),
    (
        "schema_migration_follower_read_only",
        WireFaultCode::MigrationFrozen,
    ),
    (
        "schema_migration_durability_unavailable",
        WireFaultCode::MigrationFrozen,
    ),
    (
        "schema_migration_postcondition_failed",
        WireFaultCode::MigrationFrozen,
    ),
    (
        "schema_migration_identity_mismatch",
        WireFaultCode::MigrationFrozen,
    ),
    (
        "nested_tx_not_supported",
        WireFaultCode::CallInTxNotSupported,
    ),
    (
        "unique_retry_visibility_wait_timeout",
        WireFaultCode::AsOfVisibilityTimeout,
    ),
];

#[test]
fn closed_set_is_total_one_to_one_and_round_trips() {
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
        "unknown_table",
        "unknown_db",
        "unknown_repo_scope",
        "tx_wrong_repo",
        "tx_not_found",
        "server_busy",
        "result_too_large",
        "unsupported_query_version",
        "online_backup_follower_read_only",
        "online_export_invalid_form",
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
    WireFaultCode::MigrationFrozen
);
newly_separated_label_reaches_handler!(
    schema_migration_in_doubt_reaches_handler,
    "schema_migration_in_doubt",
    WireFaultCode::MigrationFrozen
);
newly_separated_label_reaches_handler!(
    schema_migration_checksum_mismatch_reaches_handler,
    "schema_migration_checksum_mismatch",
    WireFaultCode::MigrationFrozen
);
newly_separated_label_reaches_handler!(
    schema_migration_gap_reaches_handler,
    "schema_migration_gap",
    WireFaultCode::MigrationFrozen
);
newly_separated_label_reaches_handler!(
    schema_migration_predecessor_mismatch_reaches_handler,
    "schema_migration_predecessor_mismatch",
    WireFaultCode::MigrationFrozen
);
newly_separated_label_reaches_handler!(
    schema_migration_follower_read_only_reaches_handler,
    "schema_migration_follower_read_only",
    WireFaultCode::MigrationFrozen
);
newly_separated_label_reaches_handler!(
    schema_migration_durability_unavailable_reaches_handler,
    "schema_migration_durability_unavailable",
    WireFaultCode::MigrationFrozen
);
newly_separated_label_reaches_handler!(
    schema_migration_postcondition_failed_reaches_handler,
    "schema_migration_postcondition_failed",
    WireFaultCode::MigrationFrozen
);
newly_separated_label_reaches_handler!(
    schema_migration_identity_mismatch_reaches_handler,
    "schema_migration_identity_mismatch",
    WireFaultCode::MigrationFrozen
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
    WireFaultCode::Validation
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
