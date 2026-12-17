//! Legacy string-code → `WireFault` bridge for the field-ID wire (FK1 §15).
//!
//! `DbResponse::Error` now carries the flat `WireFault` map
//! (`{0:code, …}`); member 1 (free-text DB message) is forbidden on the
//! wire. Server code and tests still speak the historical string
//! classifications, so this module owns the ONE mapping between the
//! legacy labels and the numeric fault-code namespace, plus local
//! (non-wire) accessors that reconstruct the legacy pair for tests.

use shamir_query_types::wire::{DbResponse, WireFault, WireFaultCode};

/// Map a legacy string error classification onto the numeric fault-code
/// namespace. Unmapped classifications use the fixed safe code
/// `InvalidRequest` (0) — a client-visible refusal without detail.
pub fn fault_code(code: &str) -> WireFaultCode {
    match code {
        "access_denied"
        | "permission_denied"
        | "auth_failed"
        | "denied_repo"
        | "hmac_required"
        | "hmac_mismatch"
        | "tx_forbidden"
        | "read_only_replica"
        | "token_database_denied"
        | "token_read_only"
        | "token_plaintext_write_denied"
        | "token_request_denied" => WireFaultCode::AccessDenied,
        "validation" | "visibility_wait_invalid" => WireFaultCode::Validation,
        "unique_violation" => WireFaultCode::UniqueViolation,
        "fk_violation" => WireFaultCode::FkViolation,
        "internal_error" | "encode_error" => WireFaultCode::Internal,
        _ => WireFaultCode::InvalidRequest,
    }
}

/// Inverse of [`fault_code`] for local test assertions only. Codes that
/// folded onto the same fault resolve to that fault's primary legacy
/// label. Never serialized to the wire.
pub fn db_fault_label(fault: &WireFault) -> String {
    match fault.code {
        WireFaultCode::AccessDenied => "access_denied".to_string(),
        WireFaultCode::DictionaryMismatch => "dictionary_mismatch".to_string(),
        WireFaultCode::UnknownFieldId => "unknown_field_id".to_string(),
        WireFaultCode::InternerQuotaExceeded => "interner_quota_exceeded".to_string(),
        WireFaultCode::BadSlot => "bad_slot".to_string(),
        WireFaultCode::Validation => "validation".to_string(),
        WireFaultCode::UniqueViolation => "unique_violation".to_string(),
        WireFaultCode::FkViolation => "fk_violation".to_string(),
        WireFaultCode::UnsupportedOperation => "not_supported".to_string(),
        WireFaultCode::Internal => "internal_error".to_string(),
        WireFaultCode::ConflictingBinding => "conflicting_binding".to_string(),
        WireFaultCode::MissingBinding => "missing_binding".to_string(),
        WireFaultCode::AmbiguousOutput => "ambiguous_output".to_string(),
        WireFaultCode::InvalidRequest => "invalid_request".to_string(),
        WireFaultCode::WalDurability => "wal_durability".to_string(),
        WireFaultCode::TxConflict => "tx_conflict".to_string(),
        WireFaultCode::VersionConflict => "version_conflict".to_string(),
        WireFaultCode::WalRequiresReopen => "wal_requires_reopen".to_string(),
        WireFaultCode::WalOutcomeUnknown => "wal_outcome_unknown".to_string(),
        WireFaultCode::WalRetentionExceeded => "wal_retention_exceeded".to_string(),
        WireFaultCode::CommitAdmissionRefused => "commit_admission_refused".to_string(),
        WireFaultCode::Cancelled => "cancelled".to_string(),
        WireFaultCode::MigrationFrozen => "table_migrating".to_string(),
        WireFaultCode::CallInTxNotSupported => "call_in_tx_not_supported".to_string(),
        WireFaultCode::UnboundParam => "unbound_param".to_string(),
        WireFaultCode::TxExpired => "tx_expired".to_string(),
        WireFaultCode::SkipAborted => "skip_aborted".to_string(),
    }
}

/// Local `(code, message)` reconstruction for tests. Prose messages are
/// no longer carried by the fault, so `message` mirrors the label (the
/// historical single-word classification text) rather than any payload
/// detail — never serialize this pair.
pub fn db_fault_parts(fault: &WireFault) -> (String, String) {
    let label = db_fault_label(fault);
    (label.clone(), label)
}

/// Build the flat `WireFault` error response from the legacy string
/// classification. The message is NOT carried on the wire; it exists
/// only for local logs.
pub fn db_error_response(code: impl Into<String>, message: impl std::fmt::Display) -> DbResponse {
    let _ = &message;
    DbResponse::Error {
        fault: Box::new(WireFault::code(fault_code(&code.into()))),
    }
}
