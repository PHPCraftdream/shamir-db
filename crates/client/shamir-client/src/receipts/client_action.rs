//! What a failed request means for the application: retry, recovery action,
//! unknown outcome. The fault table is the one of the TypeScript client
//! (`core/support/errors.ts`).

use shamir_query_types::batch::TransactionStatus;
use shamir_query_types::wire::WireFaultCode;

use crate::{ClientError, CloseCause};

/// Recovery the application performs after a fault; [`Self::as_str`] is the
/// name the TypeScript client uses.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClientAction {
    CorrectOrRefreshSelection,
    RefreshSchemaOrCorrectTable,
    DiscardHandle,
    RefreshHandle,
    InspectOrIdempotent,
    RemoveDependenciesOrCascade,
    CheckAvailability,
    InspectOrWaitJob,
    RefreshOrBackoff,
    RestartMigration,
    RefreshState,
    RetryAfterCatchUp,
    ResolveBinding,
    QuarantineRecovery,
    FinishPendingCreation,
    WaitForTransition,
    ReconnectAndReconcile,
    ReduceResultSize,
    ReconcileMigration,
    CorrectMigrationSet,
    ConnectToPrimary,
    RetryWithBackoff,
    CheckPrivileges,
    SignRequest,
    SimplifyRequest,
    CorrectRecord,
    CreateIndex,
}

impl ClientAction {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::CorrectOrRefreshSelection => "correct_or_refresh_selection",
            Self::RefreshSchemaOrCorrectTable => "refresh_schema_or_correct_table",
            Self::DiscardHandle => "discard_handle",
            Self::RefreshHandle => "refresh_handle",
            Self::InspectOrIdempotent => "inspect_or_idempotent",
            Self::RemoveDependenciesOrCascade => "remove_dependencies_or_cascade",
            Self::CheckAvailability => "check_availability",
            Self::InspectOrWaitJob => "inspect_or_wait_job",
            Self::RefreshOrBackoff => "refresh_or_backoff",
            Self::RestartMigration => "restart_migration",
            Self::RefreshState => "refresh_state",
            Self::RetryAfterCatchUp => "retry_after_catch_up",
            Self::ResolveBinding => "resolve_binding",
            Self::QuarantineRecovery => "quarantine_recovery",
            Self::FinishPendingCreation => "finish_pending_creation",
            Self::WaitForTransition => "wait_for_transition",
            Self::ReconnectAndReconcile => "reconnect_and_reconcile",
            Self::ReduceResultSize => "reduce_result_size",
            Self::ReconcileMigration => "reconcile_migration",
            Self::CorrectMigrationSet => "correct_migration_set",
            Self::ConnectToPrimary => "connect_to_primary",
            Self::RetryWithBackoff => "retry_with_backoff",
            Self::CheckPrivileges => "check_privileges",
            Self::SignRequest => "sign_request",
            Self::SimplifyRequest => "simplify_request",
            Self::CorrectRecord => "correct_record",
            Self::CreateIndex => "create_index",
        }
    }
}

/// `(retryable, action)` of a wire code. No wildcard arm: a new code does not
/// compile until it is classified here.
const fn fault_policy(code: WireFaultCode) -> (bool, Option<ClientAction>) {
    match code {
        WireFaultCode::InvalidRequest
        | WireFaultCode::UnknownFieldId
        | WireFaultCode::DictionaryMismatch
        | WireFaultCode::AccessDenied
        | WireFaultCode::InternerQuotaExceeded
        | WireFaultCode::BadSlot
        | WireFaultCode::Validation
        | WireFaultCode::UniqueViolation
        | WireFaultCode::FkViolation
        | WireFaultCode::UnsupportedOperation
        | WireFaultCode::Internal
        | WireFaultCode::ConflictingBinding
        | WireFaultCode::MissingBinding
        | WireFaultCode::AmbiguousOutput
        | WireFaultCode::WalDurability
        | WireFaultCode::VersionConflict
        | WireFaultCode::WalRequiresReopen
        | WireFaultCode::WalOutcomeUnknown
        | WireFaultCode::CommitAdmissionRefused
        | WireFaultCode::Cancelled
        | WireFaultCode::MigrationFrozen
        | WireFaultCode::CallInTxNotSupported
        | WireFaultCode::UnboundParam
        | WireFaultCode::TxExpired
        | WireFaultCode::SkipAborted
        | WireFaultCode::AsOfFutureVersion
        | WireFaultCode::AsOfReopenRequired
        | WireFaultCode::VisibilityFutureVersion
        | WireFaultCode::VisibilityWaitInvalid
        | WireFaultCode::WriteCommittedVisibilityPending
        | WireFaultCode::ResyncRequired
        | WireFaultCode::AsOfVisibilityTimeout
        | WireFaultCode::CursorExpired
        | WireFaultCode::CursorLimitExceeded
        | WireFaultCode::CursorPageTooLarge
        | WireFaultCode::CursorTemporalNotSupported => (false, None),
        WireFaultCode::TxConflict | WireFaultCode::WalRetentionExceeded => (true, None),
        WireFaultCode::UnknownDb | WireFaultCode::UnknownRepo => {
            (false, Some(ClientAction::CorrectOrRefreshSelection))
        }
        WireFaultCode::UnknownTable => (false, Some(ClientAction::RefreshSchemaOrCorrectTable)),
        WireFaultCode::CursorNotFound | WireFaultCode::OnlineExportNotFound => {
            (false, Some(ClientAction::DiscardHandle))
        }
        WireFaultCode::NotFound => (false, Some(ClientAction::RefreshHandle)),
        WireFaultCode::AlreadyExists => (false, Some(ClientAction::InspectOrIdempotent)),
        WireFaultCode::StillReferenced => (false, Some(ClientAction::RemoveDependenciesOrCascade)),
        WireFaultCode::OnlineExportUnavailable | WireFaultCode::BackupUnavailable => {
            (false, Some(ClientAction::CheckAvailability))
        }
        WireFaultCode::OnlineExportAlreadyRunning | WireFaultCode::BackupAlreadyRunning => {
            (false, Some(ClientAction::InspectOrWaitJob))
        }
        WireFaultCode::OnlineExportScopeUnavailable => (true, Some(ClientAction::RefreshOrBackoff)),
        WireFaultCode::MigrationRestartRequired => (false, Some(ClientAction::RestartMigration)),
        WireFaultCode::MigrationStateChanged => (false, Some(ClientAction::RefreshState)),
        WireFaultCode::MigrationResidualLag => (true, Some(ClientAction::RetryAfterCatchUp)),
        WireFaultCode::ReplicationDestinationBound => (false, Some(ClientAction::ResolveBinding)),
        WireFaultCode::ReplicationDestinationQuarantined => {
            (false, Some(ClientAction::QuarantineRecovery))
        }
        WireFaultCode::PendingCreationBarrier => (false, Some(ClientAction::FinishPendingCreation)),
        WireFaultCode::IndexDrainInProgress => (true, Some(ClientAction::WaitForTransition)),
        WireFaultCode::ServerShuttingDown => (false, Some(ClientAction::ReconnectAndReconcile)),
        WireFaultCode::ResultTooLarge => (false, Some(ClientAction::ReduceResultSize)),
        WireFaultCode::SchemaMigrationInProgress => (true, Some(ClientAction::WaitForTransition)),
        WireFaultCode::SchemaMigrationInDoubt
        | WireFaultCode::SchemaMigrationPostconditionFailed => {
            (false, Some(ClientAction::ReconcileMigration))
        }
        WireFaultCode::SchemaMigrationChecksumMismatch
        | WireFaultCode::SchemaMigrationGap
        | WireFaultCode::SchemaMigrationOperationDeferred => {
            (false, Some(ClientAction::CorrectMigrationSet))
        }
        WireFaultCode::SchemaMigrationPredecessorMismatch => {
            (false, Some(ClientAction::RefreshState))
        }
        WireFaultCode::SchemaMigrationFollowerReadOnly
        | WireFaultCode::ReadOnlyReplica
        | WireFaultCode::OnlineBackupFollowerReadOnly => {
            (true, Some(ClientAction::ConnectToPrimary))
        }
        WireFaultCode::SchemaMigrationDurabilityUnavailable | WireFaultCode::BackupIoError => {
            (false, Some(ClientAction::CheckAvailability))
        }
        WireFaultCode::SchemaMigrationIdentityMismatch
        | WireFaultCode::InvalidOwner
        | WireFaultCode::BackupInvalidDestination => {
            (false, Some(ClientAction::CorrectOrRefreshSelection))
        }
        WireFaultCode::ServerBusy
        | WireFaultCode::TxHandleConflict
        | WireFaultCode::LockTimeout => (true, Some(ClientAction::RetryWithBackoff)),
        WireFaultCode::UserExists | WireFaultCode::Timeout => {
            (false, Some(ClientAction::InspectOrIdempotent))
        }
        WireFaultCode::TxNotFound | WireFaultCode::TxTooLarge => {
            (false, Some(ClientAction::DiscardHandle))
        }
        WireFaultCode::PermissionDenied => (false, Some(ClientAction::CheckPrivileges)),
        WireFaultCode::HmacRequired | WireFaultCode::HmacMismatch => {
            (false, Some(ClientAction::SignRequest))
        }
        WireFaultCode::NestingTooDeep => (false, Some(ClientAction::SimplifyRequest)),
        WireFaultCode::MissingRequired
        | WireFaultCode::TypeMismatch
        | WireFaultCode::OutOfRange
        | WireFaultCode::NotInEnum
        | WireFaultCode::WrongLength
        | WireFaultCode::TooShort
        | WireFaultCode::TooLong
        | WireFaultCode::NullNotAllowed
        | WireFaultCode::BadFormat
        | WireFaultCode::CompareViolation => (false, Some(ClientAction::CorrectRecord)),
        WireFaultCode::FkRequiresIndex | WireFaultCode::UniqueRequiresIndex => {
            (false, Some(ClientAction::CreateIndex))
        }
        WireFaultCode::RenameIndexFailed
        | WireFaultCode::RepositoryReplaced
        | WireFaultCode::TransactionAborted => (false, Some(ClientAction::RefreshState)),
        WireFaultCode::CrossFamilyCollision
        | WireFaultCode::InvalidUsername
        | WireFaultCode::TxWrongDb
        | WireFaultCode::UnknownRepoScope
        | WireFaultCode::BufferConfigNoEffect => {
            (false, Some(ClientAction::CorrectOrRefreshSelection))
        }
        WireFaultCode::GatewayOpDisallowed => (false, Some(ClientAction::SimplifyRequest)),
        WireFaultCode::TxAlreadyOpen | WireFaultCode::TxWrongRepo => {
            (false, Some(ClientAction::DiscardHandle))
        }
        WireFaultCode::CursorIdConflict => (true, Some(ClientAction::RetryWithBackoff)),
        WireFaultCode::UnsupportedQueryVersion => (false, Some(ClientAction::CheckAvailability)),
    }
}

/// Whether a string code names a transient failure.
fn label_is_retryable(label: &str) -> bool {
    WireFaultCode::from_label(label).is_some_and(|code| fault_policy(code).0)
}

impl ClientError {
    /// Whether the same request (after an aborted commit: the whole
    /// transaction) may succeed if tried again. Never `true` when the outcome
    /// of a write is unknown, so a request timeout is not retryable here,
    /// unlike in the TypeScript client. The SDK itself retries nothing.
    pub fn is_retryable(&self) -> bool {
        match self {
            Self::ConnectTimeout(_) | Self::HandshakeTimeout(..) => true,
            Self::Db { code, .. } | Self::Server { code } => label_is_retryable(code),
            Self::TransactionOutcome(info) => {
                info.status == TransactionStatus::Aborted
                    && info
                        .abort_reason()
                        .is_some_and(|reason| fault_policy(reason.code()).0)
            }
            _ => false,
        }
    }

    /// What the application should do, for the faults that name an action.
    pub fn client_action(&self) -> Option<ClientAction> {
        let code = match self {
            Self::Db { code, .. } | Self::Server { code } => WireFaultCode::from_label(code),
            _ => self.abort_reason_code(),
        };
        code.and_then(|code| fault_policy(code).1)
    }

    /// Whether a write sent with the failed request may have been applied.
    /// Such a write must not be repeated before it is reconciled. `false` only
    /// where it is known: refused, aborted, or committed.
    pub fn is_outcome_unknown(&self) -> bool {
        match self {
            Self::TransactionOutcome(info) => info.status == TransactionStatus::Indeterminate,
            Self::Db { code, .. } => matches!(
                WireFaultCode::from_label(code),
                None | Some(
                    WireFaultCode::WalOutcomeUnknown
                        | WireFaultCode::Internal
                        | WireFaultCode::Timeout
                        | WireFaultCode::SchemaMigrationPostconditionFailed
                )
            ),
            // The envelope also reports a failure after the dispatch.
            Self::Server { code } => code == "internal_error",
            Self::Tls { .. }
            | Self::Handshake { .. }
            | Self::HandshakeTimeout(..)
            | Self::ConnectTimeout(_)
            | Self::InvalidUsername(_)
            | Self::InvalidCredential(_)
            | Self::PrimaryLoginRequired
            | Self::IdentityRotationPending { .. }
            | Self::UnknownServer { .. }
            | Self::InvalidPassword(_)
            | Self::ConnectionClosed(CloseCause::PasswordChanged)
            | Self::Encode(_)
            | Self::IdEncodingWithRefs { .. }
            | Self::AsOfVisibilityTimeout { .. }
            | Self::AsOfFutureVersion { .. }
            | Self::AsOfReopenRequired { .. }
            | Self::ResyncRequired { .. }
            | Self::VisibilityFutureVersion { .. }
            | Self::VisibilityWaitInvalid { .. }
            | Self::WriteCommittedVisibilityPending { .. } => false,
            // Lost transport or unreadable reply; a new variant lands here.
            _ => true,
        }
    }
}
