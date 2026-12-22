//! Retry, recovery action and unknown outcome, pinned against the tables of
//! the TypeScript client (`core/support/errors.ts`).

use std::time::Duration;

use shamir_query_types::batch::{TransactionInfo, TransactionStatus};
use shamir_query_types::wire::{WireFault, WireFaultCode};

use crate::{ClientError, CloseCause};

/// `RETRYABLE_ERROR_CODES` of TypeScript.
const RETRYABLE: [&str; 13] = [
    "lock_timeout",
    "tx_conflict",
    "read_only_replica",
    "wal_retention_exceeded",
    "server_busy",
    "online_export_scope_unavailable",
    "migration_residual_lag",
    "index_drain_in_progress",
    "schema_migration_in_progress",
    "schema_migration_follower_read_only",
    "tx_handle_conflict",
    "online_backup_follower_read_only",
    "cursor_id_conflict",
];

/// `FAULT_CODE_CLIENT_ACTION` of TypeScript.
const ACTIONS: [(&str, &str); 73] = [
    ("unknown_db", "correct_or_refresh_selection"),
    ("unknown_repo", "correct_or_refresh_selection"),
    ("unknown_table", "refresh_schema_or_correct_table"),
    ("cursor_not_found", "discard_handle"),
    ("not_found", "refresh_handle"),
    ("exists", "inspect_or_idempotent"),
    ("still_referenced", "remove_dependencies_or_cascade"),
    ("online_export_not_found", "discard_handle"),
    ("online_export_unavailable", "check_availability"),
    ("online_export_already_running", "inspect_or_wait_job"),
    ("online_export_scope_unavailable", "refresh_or_backoff"),
    ("backup_already_running", "inspect_or_wait_job"),
    ("backup_unavailable", "check_availability"),
    ("migration_restart_required", "restart_migration"),
    ("migration_state_changed", "refresh_state"),
    ("migration_residual_lag", "retry_after_catch_up"),
    ("replication_destination_bound", "resolve_binding"),
    ("replication_destination_quarantined", "quarantine_recovery"),
    ("pending_creation_barrier", "finish_pending_creation"),
    ("index_drain_in_progress", "wait_for_transition"),
    ("server_shutting_down", "reconnect_and_reconcile"),
    ("result_too_large", "reduce_result_size"),
    ("schema_migration_in_progress", "wait_for_transition"),
    ("schema_migration_in_doubt", "reconcile_migration"),
    (
        "schema_migration_checksum_mismatch",
        "correct_migration_set",
    ),
    ("schema_migration_gap", "correct_migration_set"),
    ("schema_migration_predecessor_mismatch", "refresh_state"),
    ("schema_migration_follower_read_only", "connect_to_primary"),
    (
        "schema_migration_durability_unavailable",
        "check_availability",
    ),
    (
        "schema_migration_postcondition_failed",
        "reconcile_migration",
    ),
    (
        "schema_migration_identity_mismatch",
        "correct_or_refresh_selection",
    ),
    (
        "schema_migration_operation_deferred",
        "correct_migration_set",
    ),
    ("server_busy", "retry_with_backoff"),
    ("user_exists", "inspect_or_idempotent"),
    ("tx_not_found", "discard_handle"),
    ("tx_too_large", "discard_handle"),
    ("tx_handle_conflict", "retry_with_backoff"),
    ("timeout", "inspect_or_idempotent"),
    ("lock_timeout", "retry_with_backoff"),
    ("read_only_replica", "connect_to_primary"),
    ("online_backup_follower_read_only", "connect_to_primary"),
    ("permission_denied", "check_privileges"),
    ("hmac_required", "sign_request"),
    ("hmac_mismatch", "sign_request"),
    ("invalid_owner", "correct_or_refresh_selection"),
    ("backup_invalid_destination", "correct_or_refresh_selection"),
    ("backup_io_error", "check_availability"),
    ("nesting_too_deep", "simplify_request"),
    ("missing_required", "correct_record"),
    ("type_mismatch", "correct_record"),
    ("out_of_range", "correct_record"),
    ("not_in_enum", "correct_record"),
    ("wrong_length", "correct_record"),
    ("too_short", "correct_record"),
    ("too_long", "correct_record"),
    ("null_not_allowed", "correct_record"),
    ("bad_format", "correct_record"),
    ("compare_violation", "correct_record"),
    ("fk_requires_index", "create_index"),
    ("unique_requires_index", "create_index"),
    ("rename_index_failed", "refresh_state"),
    ("cross_family_collision", "correct_or_refresh_selection"),
    ("repository_replaced", "refresh_state"),
    ("gateway_op_disallowed", "simplify_request"),
    ("invalid_username", "correct_or_refresh_selection"),
    ("tx_already_open", "discard_handle"),
    ("tx_wrong_db", "correct_or_refresh_selection"),
    ("tx_wrong_repo", "discard_handle"),
    ("unknown_repo_scope", "correct_or_refresh_selection"),
    ("buffer_config_no_effect", "correct_or_refresh_selection"),
    ("cursor_id_conflict", "retry_with_backoff"),
    ("unsupported_query_version", "check_availability"),
    ("transaction_aborted", "refresh_state"),
];

fn db(code: &str) -> ClientError {
    ClientError::Db {
        code: code.into(),
        message: String::new(),
        fault: None,
    }
}

#[test]
fn every_wire_code_follows_the_typescript_tables() {
    assert!(WireFaultCode::all().count() >= 111, "closed code space");
    for code in WireFaultCode::all() {
        let label = code.label();
        let error = db(label);
        assert_eq!(error.is_retryable(), RETRYABLE.contains(&label), "{label}");
        let action = ACTIONS
            .iter()
            .find(|(name, _)| *name == label)
            .map(|(_, action)| *action);
        assert_eq!(error.client_action().map(|a| a.as_str()), action, "{label}");
    }
    for label in RETRYABLE {
        assert!(db(label).is_retryable(), "{label}");
    }
}

#[test]
fn a_write_with_an_unknown_outcome_is_not_retryable() {
    let unknown = [
        ClientError::RequestTimeout(Duration::from_secs(1)),
        ClientError::ConnectionClosed(CloseCause::PeerEof),
        ClientError::Server {
            code: "internal_error".into(),
        },
        db("wal_outcome_unknown"),
        db("internal"),
        db("timeout"),
        ClientError::TransactionOutcome(Box::new(TransactionInfo::indeterminate(1, 2, 3))),
    ];
    for error in unknown {
        assert!(error.is_outcome_unknown(), "{error}");
        assert!(!error.is_retryable(), "{error}");
    }
}

#[test]
fn a_refusal_is_a_known_outcome() {
    let known = [
        db("access_denied"),
        db("version_conflict"),
        db("write_committed_visibility_pending"),
        ClientError::Server {
            code: "session_expired".into(),
        },
        ClientError::ConnectTimeout(Duration::from_secs(1)),
    ];
    for error in known {
        assert!(!error.is_outcome_unknown(), "{error}");
    }
    assert!(ClientError::ConnectTimeout(Duration::from_secs(1)).is_retryable());
}

#[test]
fn an_aborted_commit_is_retryable_by_its_reason() {
    let aborted = |code| {
        let info = TransactionInfo::aborted(7, WireFault::code(code));
        assert_eq!(info.status, TransactionStatus::Aborted);
        ClientError::TransactionOutcome(Box::new(info))
    };
    let conflict = aborted(WireFaultCode::TxConflict);
    assert!(conflict.is_retryable());
    assert!(!conflict.is_outcome_unknown());
    assert!(!aborted(WireFaultCode::UniqueViolation).is_retryable());
    assert_eq!(
        aborted(WireFaultCode::UnknownTable)
            .client_action()
            .map(|a| a.as_str()),
        Some("refresh_schema_or_correct_table")
    );
}

#[test]
fn a_version_conflict_and_a_lost_cursor_are_asked_by_name() {
    assert!(db("version_conflict").is_version_conflict());
    assert!(!db("tx_conflict").is_version_conflict());
    assert!(db("cursor_not_found").is_cursor_handle_lost());
    assert!(db("cursor_expired").is_cursor_handle_lost());
    assert!(!db("not_found").is_cursor_handle_lost());
}
