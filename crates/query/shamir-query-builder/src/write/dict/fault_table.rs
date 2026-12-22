//! Guest fault table (FKD1 §4): the numeric [`WireFaultCode`] maps onto a
//! closed guest error-kind enum. Kind 1 carries the numeric code; kinds
//! 2/3 are the compile-time reference guards and are unchanged. Total
//! over all codes.

use shamir_query_types::wire::WireFaultCode;

/// Closed guest error kinds. Every server fault is a kind-1 `db_error`
/// carrying its numeric code; no free text, no legacy labels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuestFaultKind {
    /// Server-reported fault; carries the numeric `WireFaultCode`.
    DbError(WireFaultCode),
    /// Batch reference did not resolve to the expected scalar (kind 2).
    BatchReferenceUnresolved,
    /// Malformed response shape (kind 3).
    MalformedShape,
}

impl GuestFaultKind {
    /// The numeric guest error kind (1 = db_error, 2 = batch reference,
    /// 3 = malformed shape), for the guest's `raise_error` bridge.
    pub const fn kind_id(self) -> u8 {
        match self {
            GuestFaultKind::DbError(_) => 1,
            GuestFaultKind::BatchReferenceUnresolved => 2,
            GuestFaultKind::MalformedShape => 3,
        }
    }

    /// The numeric fault code of a kind-1 fault, if any.
    pub const fn fault_code(self) -> Option<u64> {
        match self {
            GuestFaultKind::DbError(code) => Some(code as u64),
            _ => None,
        }
    }
}

/// Total mapping from every [`WireFaultCode`] to its guest error kind.
pub const fn guest_fault_kind(code: WireFaultCode) -> GuestFaultKind {
    GuestFaultKind::DbError(code)
}

const ALL_CODES: [WireFaultCode; 86] = [
    WireFaultCode::InvalidRequest,
    WireFaultCode::UnknownFieldId,
    WireFaultCode::DictionaryMismatch,
    WireFaultCode::AccessDenied,
    WireFaultCode::InternerQuotaExceeded,
    WireFaultCode::BadSlot,
    WireFaultCode::Validation,
    WireFaultCode::UniqueViolation,
    WireFaultCode::FkViolation,
    WireFaultCode::UnsupportedOperation,
    WireFaultCode::Internal,
    WireFaultCode::ConflictingBinding,
    WireFaultCode::MissingBinding,
    WireFaultCode::AmbiguousOutput,
    WireFaultCode::WalDurability,
    WireFaultCode::TxConflict,
    WireFaultCode::VersionConflict,
    WireFaultCode::WalRequiresReopen,
    WireFaultCode::WalOutcomeUnknown,
    WireFaultCode::WalRetentionExceeded,
    WireFaultCode::CommitAdmissionRefused,
    WireFaultCode::Cancelled,
    WireFaultCode::MigrationFrozen,
    WireFaultCode::CallInTxNotSupported,
    WireFaultCode::UnboundParam,
    WireFaultCode::TxExpired,
    WireFaultCode::SkipAborted,
    WireFaultCode::AsOfFutureVersion,
    WireFaultCode::AsOfReopenRequired,
    WireFaultCode::VisibilityFutureVersion,
    WireFaultCode::VisibilityWaitInvalid,
    WireFaultCode::WriteCommittedVisibilityPending,
    WireFaultCode::ResyncRequired,
    WireFaultCode::AsOfVisibilityTimeout,
    WireFaultCode::CursorExpired,
    WireFaultCode::CursorLimitExceeded,
    WireFaultCode::CursorPageTooLarge,
    WireFaultCode::CursorTemporalNotSupported,
    WireFaultCode::UnknownDb,
    WireFaultCode::UnknownRepo,
    WireFaultCode::UnknownTable,
    WireFaultCode::CursorNotFound,
    WireFaultCode::NotFound,
    WireFaultCode::AlreadyExists,
    WireFaultCode::StillReferenced,
    WireFaultCode::OnlineExportNotFound,
    WireFaultCode::OnlineExportUnavailable,
    WireFaultCode::OnlineExportAlreadyRunning,
    WireFaultCode::OnlineExportScopeUnavailable,
    WireFaultCode::BackupAlreadyRunning,
    WireFaultCode::BackupUnavailable,
    WireFaultCode::MigrationRestartRequired,
    WireFaultCode::MigrationStateChanged,
    WireFaultCode::MigrationResidualLag,
    WireFaultCode::ReplicationDestinationBound,
    WireFaultCode::ReplicationDestinationQuarantined,
    WireFaultCode::PendingCreationBarrier,
    WireFaultCode::IndexDrainInProgress,
    WireFaultCode::ServerShuttingDown,
    WireFaultCode::ResultTooLarge,
    WireFaultCode::SchemaMigrationInProgress,
    WireFaultCode::SchemaMigrationInDoubt,
    WireFaultCode::SchemaMigrationChecksumMismatch,
    WireFaultCode::SchemaMigrationGap,
    WireFaultCode::SchemaMigrationPredecessorMismatch,
    WireFaultCode::SchemaMigrationFollowerReadOnly,
    WireFaultCode::SchemaMigrationDurabilityUnavailable,
    WireFaultCode::SchemaMigrationPostconditionFailed,
    WireFaultCode::SchemaMigrationIdentityMismatch,
    WireFaultCode::SchemaMigrationOperationDeferred,
    WireFaultCode::ServerBusy,
    WireFaultCode::UserExists,
    WireFaultCode::TxNotFound,
    WireFaultCode::TxTooLarge,
    WireFaultCode::TxHandleConflict,
    WireFaultCode::Timeout,
    WireFaultCode::LockTimeout,
    WireFaultCode::ReadOnlyReplica,
    WireFaultCode::OnlineBackupFollowerReadOnly,
    WireFaultCode::PermissionDenied,
    WireFaultCode::HmacRequired,
    WireFaultCode::HmacMismatch,
    WireFaultCode::InvalidOwner,
    WireFaultCode::BackupInvalidDestination,
    WireFaultCode::BackupIoError,
    WireFaultCode::NestingTooDeep,
];

/// Map a raw numeric fault code; `None` for a code outside the closed set.
pub const fn guest_fault_from_raw(raw: u64) -> Option<GuestFaultKind> {
    if raw < ALL_CODES.len() as u64 {
        Some(guest_fault_kind(ALL_CODES[raw as usize]))
    } else {
        None
    }
}
