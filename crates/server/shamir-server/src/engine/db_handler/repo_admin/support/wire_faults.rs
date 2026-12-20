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
        "access_denied" | "permission_denied" | "auth_failed" | "denied_repo" | "hmac_required"
        | "hmac_mismatch" | "tx_forbidden" | "read_only_replica" => WireFaultCode::AccessDenied,
        "validation" => WireFaultCode::Validation,
        // Visibility-family classifications each keep their OWN numeric
        // code (FK1 §15: stable one-to-one mapping for every public error
        // classification); the labels equal the historical strings.
        "as_of_future_version" => WireFaultCode::AsOfFutureVersion,
        "as_of_reopen_required" => WireFaultCode::AsOfReopenRequired,
        "visibility_future_version" => WireFaultCode::VisibilityFutureVersion,
        "visibility_wait_invalid" => WireFaultCode::VisibilityWaitInvalid,
        "write_committed_visibility_pending" => WireFaultCode::WriteCommittedVisibilityPending,
        "as_of_visibility_timeout" => WireFaultCode::AsOfVisibilityTimeout,
        "resync_required" => WireFaultCode::ResyncRequired,
        "unique_violation" => WireFaultCode::UniqueViolation,
        "fk_violation" => WireFaultCode::FkViolation,
        // Numeric-namespace labels whose codes have no historical string
        // classification; the documented round trip requires them.
        "unknown_field_id" => WireFaultCode::UnknownFieldId,
        "dictionary_mismatch" => WireFaultCode::DictionaryMismatch,
        "interner_quota_exceeded" => WireFaultCode::InternerQuotaExceeded,
        "bad_slot" => WireFaultCode::BadSlot,
        "conflicting_binding" => WireFaultCode::ConflictingBinding,
        "missing_binding" => WireFaultCode::MissingBinding,
        "ambiguous_output" => WireFaultCode::AmbiguousOutput,
        // Legacy CANCELLED classification has its dedicated numeric code (21), not the catch-all.
        "cancelled" => WireFaultCode::Cancelled,
        "not_supported" | "online_export_not_configured" => WireFaultCode::UnsupportedOperation,
        "internal_error" | "internal" | "encode_error" => WireFaultCode::Internal,
        // Explicit safe-code folds: the namespace has no not-found, conflict
        // or capacity variant, so state misses and malformed input share the
        // fixed `InvalidRequest` refusal.
        "tx_not_found"
        | "tx_wrong_db"
        | "tx_wrong_repo"
        | "tx_expired"
        | "tx_handle_conflict"
        | "tx_already_open"
        | "tx_too_large"
        | "tx_error"
        | "server_busy"
        | "result_too_large"
        | "wal_requires_reopen"
        | "unsupported_query_version"
        | "unknown_table"
        | "not_found"
        | "cursor_not_found"
        | "cursor_id_conflict"
        | "cursor_error"
        | "invalid_username"
        | "query"
        | "online_backup_follower_read_only"
        | "schema_migration_follower_read_only"
        | "online_export_invalid_form" => WireFaultCode::InvalidRequest,
        // Explicit folds for the remaining classified refusals so NO
        // classified code silently lands on the catch-all: budget / limit /
        // pagination / timeout families share `Validation` (a caller-shape
        // refusal); the not-supported family shares
        // `UnsupportedOperation`. Each keeps its DISTINCT legacy label —
        // the numeric namespace has no per-limit codes, so the fold is the
        // namespace's contract, never a silent `Internal`.
        "pagination_too_large"
        | "work_budget_exceeded"
        | "nesting_too_deep"
        | "too_many_iterations"
        | "limits"
        | "timeout"
        | "lock_timeout"
        | "cursor_expired"
        | "cursor_limit_exceeded"
        | "cursor_page_too_large"
        | "invalid_page_size" => WireFaultCode::Validation,
        "tx_cross_repo_not_supported"
        | "cursor_temporal_not_supported"
        | "cursor_with_version_not_supported" => WireFaultCode::UnsupportedOperation,
        // Genuinely unknown classifications stay a visible client refusal
        // (`InvalidRequest`), never `Internal` — a wrong-shape reply must
        // not masquerade as a server defect.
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
        WireFaultCode::AsOfFutureVersion => "as_of_future_version".to_string(),
        WireFaultCode::AsOfReopenRequired => "as_of_reopen_required".to_string(),
        WireFaultCode::VisibilityFutureVersion => "visibility_future_version".to_string(),
        WireFaultCode::VisibilityWaitInvalid => "visibility_wait_invalid".to_string(),
        WireFaultCode::WriteCommittedVisibilityPending => {
            "write_committed_visibility_pending".to_string()
        }
        WireFaultCode::ResyncRequired => "resync_required".to_string(),
        WireFaultCode::AsOfVisibilityTimeout => "as_of_visibility_timeout".to_string(),
    }
}

/// Local `(code, message)` reconstruction for tests. Prose is not carried
/// by the fault; the message is rebuilt from the structured members: the
/// label, plus the refused wire member id when the fault names one
/// (task #2334: `invalid_request: member 13`). Never serialize this pair.
pub fn db_fault_parts(fault: &WireFault) -> (String, String) {
    let label = db_fault_label(fault);
    let message = match fault.grammar_member {
        Some(member) => format!("{label}: member {member}"),
        None => label.clone(),
    };
    (label, message)
}

/// Extract the wire member id a decode refusal names: the strict decoder's
/// structured `member <n>` context, or serde's `integer `<n>`` field-index
/// diagnostic. Digits only — untrusted body text is never echoed.
fn decode_member_hint(message: &str) -> Option<u64> {
    fn after_prefix(prefix: &str, message: &str) -> Option<u64> {
        let mut rest = message;
        while let Some(pos) = rest.find(prefix) {
            let after = &rest[pos + prefix.len()..];
            let digits: String = after.chars().take_while(char::is_ascii_digit).collect();
            if let Ok(n) = digits.parse::<u64>() {
                return Some(n);
            }
            rest = after;
        }
        None
    }
    after_prefix("member ", message).or_else(|| after_prefix("integer `", message))
}

/// Build the flat `WireFault` error response from the legacy string
/// classification. Free-text messages are NOT carried on the wire; when the
/// message names a refused wire member id, it is carried structurally in
/// fault member 8 (`grammar_member`).
pub fn db_error_response(code: impl Into<String>, message: impl std::fmt::Display) -> DbResponse {
    let message = message.to_string();
    let legacy_code = code.into();
    let grammar_member = decode_member_hint(&message);
    let fault_code = fault_code(&legacy_code);
    // CI-diagnosability without free text on the wire: every refusal logs
    // its classification, the refused member (when the decoder named one)
    // and the server-owned cause here, at warn, so a bare
    // `WireFault { code, .. }` on the client always has a matching line in
    // the server log.
    tracing::warn!(
        code = %legacy_code,
        fault = fault_code.label(),
        member = grammar_member,
        cause = %message,
        "request refused; classified as a wire fault",
    );
    DbResponse::Error {
        fault: Box::new(WireFault {
            grammar_member,
            ..WireFault::code(fault_code)
        }),
    }
}
