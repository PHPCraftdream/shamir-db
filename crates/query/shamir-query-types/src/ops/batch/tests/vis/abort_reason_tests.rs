//! Closed numeric abort-reason contract: stable ids, one-to-one fault codes,
//! and decoded numeric reasons on `TransactionInfo`.

use crate::batch::{TransactionAbortReason, TransactionInfo, TransactionStatus};
use crate::wire::codec::{wire_decode, wire_encode};
use crate::wire::{WireFault, WireFaultCode};

fn numeric_member(value: &rmpv::Value, member: u64) -> Option<&rmpv::Value> {
    match value {
        rmpv::Value::Map(map) => map.iter().find_map(|(key, value)| {
            matches!(key, rmpv::Value::Integer(i) if i.as_u64() == Some(member)).then_some(value)
        }),
        _ => None,
    }
}

#[test]
fn abort_reason_enum_ids_are_the_stable_wire_fault_codes() {
    let table = [
        (
            0u64,
            "invalid_request",
            TransactionAbortReason::InvalidRequest,
            WireFaultCode::InvalidRequest,
        ),
        (
            1,
            "unknown_field_id",
            TransactionAbortReason::UnknownFieldId,
            WireFaultCode::UnknownFieldId,
        ),
        (
            2,
            "dictionary_mismatch",
            TransactionAbortReason::DictionaryMismatch,
            WireFaultCode::DictionaryMismatch,
        ),
        (
            3,
            "access_denied",
            TransactionAbortReason::AccessDenied,
            WireFaultCode::AccessDenied,
        ),
        (
            4,
            "interner_quota_exceeded",
            TransactionAbortReason::InternerQuotaExceeded,
            WireFaultCode::InternerQuotaExceeded,
        ),
        (
            5,
            "bad_slot",
            TransactionAbortReason::BadSlot,
            WireFaultCode::BadSlot,
        ),
        (
            6,
            "validation",
            TransactionAbortReason::Validation,
            WireFaultCode::Validation,
        ),
        (
            7,
            "unique_violation",
            TransactionAbortReason::UniqueViolation,
            WireFaultCode::UniqueViolation,
        ),
        (
            8,
            "fk_violation",
            TransactionAbortReason::FkViolation,
            WireFaultCode::FkViolation,
        ),
        (
            9,
            "unsupported_operation",
            TransactionAbortReason::UnsupportedOperation,
            WireFaultCode::UnsupportedOperation,
        ),
        (
            10,
            "internal",
            TransactionAbortReason::Internal,
            WireFaultCode::Internal,
        ),
        (
            11,
            "conflicting_binding",
            TransactionAbortReason::ConflictingBinding,
            WireFaultCode::ConflictingBinding,
        ),
        (
            12,
            "missing_binding",
            TransactionAbortReason::MissingBinding,
            WireFaultCode::MissingBinding,
        ),
        (
            13,
            "ambiguous_output",
            TransactionAbortReason::AmbiguousOutput,
            WireFaultCode::AmbiguousOutput,
        ),
        (
            14,
            "wal_durability",
            TransactionAbortReason::WalDurability,
            WireFaultCode::WalDurability,
        ),
        (
            15,
            "tx_conflict",
            TransactionAbortReason::TxConflict,
            WireFaultCode::TxConflict,
        ),
        (
            16,
            "version_conflict",
            TransactionAbortReason::VersionConflict,
            WireFaultCode::VersionConflict,
        ),
        (
            17,
            "wal_requires_reopen",
            TransactionAbortReason::WalRequiresReopen,
            WireFaultCode::WalRequiresReopen,
        ),
        (
            18,
            "wal_outcome_unknown",
            TransactionAbortReason::WalOutcomeUnknown,
            WireFaultCode::WalOutcomeUnknown,
        ),
        (
            19,
            "wal_retention_exceeded",
            TransactionAbortReason::WalRetentionExceeded,
            WireFaultCode::WalRetentionExceeded,
        ),
        (
            20,
            "commit_admission_refused",
            TransactionAbortReason::CommitAdmissionRefused,
            WireFaultCode::CommitAdmissionRefused,
        ),
        (
            21,
            "cancelled",
            TransactionAbortReason::Cancelled,
            WireFaultCode::Cancelled,
        ),
        (
            22,
            "table_migrating",
            TransactionAbortReason::MigrationFrozen,
            WireFaultCode::MigrationFrozen,
        ),
        (
            23,
            "call_in_tx_not_supported",
            TransactionAbortReason::CallInTxNotSupported,
            WireFaultCode::CallInTxNotSupported,
        ),
        (
            24,
            "unbound_param",
            TransactionAbortReason::UnboundParam,
            WireFaultCode::UnboundParam,
        ),
        (
            25,
            "tx_expired",
            TransactionAbortReason::TxExpired,
            WireFaultCode::TxExpired,
        ),
        (
            26,
            "skip_aborted",
            TransactionAbortReason::SkipAborted,
            WireFaultCode::SkipAborted,
        ),
        (
            27,
            "as_of_future_version",
            TransactionAbortReason::AsOfFutureVersion,
            WireFaultCode::AsOfFutureVersion,
        ),
        (
            28,
            "as_of_reopen_required",
            TransactionAbortReason::AsOfReopenRequired,
            WireFaultCode::AsOfReopenRequired,
        ),
        (
            29,
            "visibility_future_version",
            TransactionAbortReason::VisibilityFutureVersion,
            WireFaultCode::VisibilityFutureVersion,
        ),
        (
            30,
            "visibility_wait_invalid",
            TransactionAbortReason::VisibilityWaitInvalid,
            WireFaultCode::VisibilityWaitInvalid,
        ),
        (
            31,
            "write_committed_visibility_pending",
            TransactionAbortReason::WriteCommittedVisibilityPending,
            WireFaultCode::WriteCommittedVisibilityPending,
        ),
        (
            32,
            "resync_required",
            TransactionAbortReason::ResyncRequired,
            WireFaultCode::ResyncRequired,
        ),
        (
            33,
            "as_of_visibility_timeout",
            TransactionAbortReason::AsOfVisibilityTimeout,
            WireFaultCode::AsOfVisibilityTimeout,
        ),
        (
            34,
            "cursor_expired",
            TransactionAbortReason::CursorExpired,
            WireFaultCode::CursorExpired,
        ),
        (
            35,
            "cursor_limit_exceeded",
            TransactionAbortReason::CursorLimitExceeded,
            WireFaultCode::CursorLimitExceeded,
        ),
        (
            36,
            "cursor_page_too_large",
            TransactionAbortReason::CursorPageTooLarge,
            WireFaultCode::CursorPageTooLarge,
        ),
        (
            37,
            "cursor_temporal_not_supported",
            TransactionAbortReason::CursorTemporalNotSupported,
            WireFaultCode::CursorTemporalNotSupported,
        ),
        (
            38,
            "unknown_db",
            TransactionAbortReason::UnknownDb,
            WireFaultCode::UnknownDb,
        ),
        (
            39,
            "unknown_repo",
            TransactionAbortReason::UnknownRepo,
            WireFaultCode::UnknownRepo,
        ),
        (
            40,
            "unknown_table",
            TransactionAbortReason::UnknownTable,
            WireFaultCode::UnknownTable,
        ),
        (
            41,
            "cursor_not_found",
            TransactionAbortReason::CursorNotFound,
            WireFaultCode::CursorNotFound,
        ),
        (
            42,
            "not_found",
            TransactionAbortReason::NotFound,
            WireFaultCode::NotFound,
        ),
        (
            43,
            "exists",
            TransactionAbortReason::AlreadyExists,
            WireFaultCode::AlreadyExists,
        ),
        (
            44,
            "still_referenced",
            TransactionAbortReason::StillReferenced,
            WireFaultCode::StillReferenced,
        ),
        (
            45,
            "online_export_not_found",
            TransactionAbortReason::OnlineExportNotFound,
            WireFaultCode::OnlineExportNotFound,
        ),
        (
            46,
            "online_export_unavailable",
            TransactionAbortReason::OnlineExportUnavailable,
            WireFaultCode::OnlineExportUnavailable,
        ),
        (
            47,
            "online_export_already_running",
            TransactionAbortReason::OnlineExportAlreadyRunning,
            WireFaultCode::OnlineExportAlreadyRunning,
        ),
        (
            48,
            "online_export_scope_unavailable",
            TransactionAbortReason::OnlineExportScopeUnavailable,
            WireFaultCode::OnlineExportScopeUnavailable,
        ),
        (
            49,
            "backup_already_running",
            TransactionAbortReason::BackupAlreadyRunning,
            WireFaultCode::BackupAlreadyRunning,
        ),
        (
            50,
            "backup_unavailable",
            TransactionAbortReason::BackupUnavailable,
            WireFaultCode::BackupUnavailable,
        ),
        (
            51,
            "migration_restart_required",
            TransactionAbortReason::MigrationRestartRequired,
            WireFaultCode::MigrationRestartRequired,
        ),
        (
            52,
            "migration_state_changed",
            TransactionAbortReason::MigrationStateChanged,
            WireFaultCode::MigrationStateChanged,
        ),
        (
            53,
            "migration_residual_lag",
            TransactionAbortReason::MigrationResidualLag,
            WireFaultCode::MigrationResidualLag,
        ),
        (
            54,
            "replication_destination_bound",
            TransactionAbortReason::ReplicationDestinationBound,
            WireFaultCode::ReplicationDestinationBound,
        ),
        (
            55,
            "replication_destination_quarantined",
            TransactionAbortReason::ReplicationDestinationQuarantined,
            WireFaultCode::ReplicationDestinationQuarantined,
        ),
        (
            56,
            "pending_creation_barrier",
            TransactionAbortReason::PendingCreationBarrier,
            WireFaultCode::PendingCreationBarrier,
        ),
        (
            57,
            "index_drain_in_progress",
            TransactionAbortReason::IndexDrainInProgress,
            WireFaultCode::IndexDrainInProgress,
        ),
        (
            58,
            "server_shutting_down",
            TransactionAbortReason::ServerShuttingDown,
            WireFaultCode::ServerShuttingDown,
        ),
        (
            59,
            "result_too_large",
            TransactionAbortReason::ResultTooLarge,
            WireFaultCode::ResultTooLarge,
        ),
    ];
    for (id, label, reason, code) in table {
        assert_eq!(reason.as_u64(), id);
        assert_eq!(reason.code(), code);
        assert_eq!(code.label(), label);
        assert_eq!(TransactionAbortReason::from_number(id), Some(reason));
        assert_eq!(TransactionAbortReason::from_code(code), reason);
        assert_eq!(WireFaultCode::from(reason), code);
        assert_eq!(TransactionAbortReason::from(code), reason);
        assert_eq!(reason.fault(), WireFault::code(code));
    }
    assert_eq!(TransactionAbortReason::from_number(60), None);
    assert_eq!(TransactionAbortReason::from_number(u64::MAX), None);
}

#[test]
fn aborted_transaction_info_roundtrips_each_numeric_reason() {
    for reason in [
        TransactionAbortReason::Validation,
        TransactionAbortReason::TxConflict,
        TransactionAbortReason::CallInTxNotSupported,
        TransactionAbortReason::WalDurability,
        TransactionAbortReason::SkipAborted,
    ] {
        let info = TransactionInfo::aborted_reason(11, reason);
        assert_eq!(info.status, TransactionStatus::Aborted);
        assert_eq!(info.abort_reason(), Some(reason));
        assert_eq!(info.abort_code, Some(reason.as_u64()));
        assert_eq!(info.reason, Some(reason.fault()));
        assert_eq!(info.validate(), Ok(()));
        let bytes = wire_encode(&info).unwrap();
        let decoded: TransactionInfo = wire_decode(&bytes).unwrap();
        assert_eq!(decoded, info);
        assert_eq!(decoded.abort_reason(), Some(reason));
        assert_eq!(decoded.abort_code, Some(reason.as_u64()));
        // Member 3 (`abort_code`) and member 2 `reason` member 0 both carry
        // the stable numeric id on the decoded numeric wire.
        let raw = rmpv::decode::read_value(&mut &bytes[..]).unwrap();
        assert_eq!(
            numeric_member(&raw, 3).and_then(|value| value.as_u64()),
            Some(reason.as_u64())
        );
        let reason_map = numeric_member(&raw, 2).expect("reason member present");
        assert_eq!(
            numeric_member(reason_map, 0).and_then(|value| value.as_u64()),
            Some(reason.as_u64())
        );
    }
}

#[test]
fn legacy_abort_without_abort_code_derives_reason_from_numeric_fault() {
    // tx_id 7, status Aborted (1), reason WireFault {0: TxConflict(15)};
    // member 3 abort_code is omitted.
    let legacy = [0x83, 0x00, 0x07, 0x01, 0x01, 0x02, 0x81, 0x00, 0x0f];
    let info: TransactionInfo = wire_decode(&legacy).expect("decode legacy payload");
    assert_eq!(info.abort_code, None);
    assert_eq!(
        info.abort_reason(),
        Some(TransactionAbortReason::TxConflict)
    );
    assert_eq!(
        info.reason,
        Some(WireFault::code(WireFaultCode::TxConflict))
    );
    assert_eq!(info.validate(), Ok(()));
}
