//! Host-side validation accumulator + [`QueryValue`] encoder.
//!
//! Mirrors the SDK guest-side `Validation` API (`shamir_sdk::validation::Validation`)
//! but operates on [`QueryValue`] rather than the SDK's msgpack-wire `Value`.
//! Errors are lane-1 numeric faults: each [`ValidationError`] is a transparent
//! wrapper around a [`WireFault`]. The encoder output is the Map form
//! `{ "errors": List<err>, "stop": Bool }` that `decode_validation_result`
//! round-trips (see Seam 2.2 of the Phase 0 findings for the exact contract).
//! Field paths cross this local WASM-ABI boundary in the guest's historical
//! named form only through the supplied speller — a dictionary adapter, never
//! a stored or parallel named path.

use shamir_query_types::read::{FieldId, IdPath};
use shamir_query_types::validator::ValidationError;
use shamir_query_types::wire::{WireFault, WireFaultCode};
use shamir_types::types::common::new_map;
use shamir_types::types::value::QueryValue;

/// Stable numeric code for a field-bound rule refusal that has no dedicated
/// fault code (lane 1 exposes only `UniqueViolation` / `FkViolation`
/// categories; every other declarative-rule refusal maps to `Validation`).
pub(crate) const RULE_FAULT: WireFaultCode = WireFaultCode::Validation;

/// Record-level fault (no field path).
pub(crate) fn record_fault(code: WireFaultCode) -> WireFault {
    WireFault::code(code)
}

/// Field-scoped fault. The path is republished with the validator's repo
/// scope slot — a `WireFault` path without a repo scope is invalid.
pub(crate) fn field_fault(repo: u64, path: &IdPath, code: WireFaultCode) -> WireFault {
    WireFault {
        repo: Some(repo),
        path: Some(path.clone()),
        ..WireFault::code(code)
    }
}

/// Host-side validation result accumulator.
///
/// `errors` is a list of numeric field-bound faults; `stop` requests the
/// engine to skip remaining validators for the current write.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Validation {
    /// Field-bound faults. An empty list means the write is accepted.
    pub errors: Vec<ValidationError>,
    /// If `true`, the engine stops evaluating further validators.
    pub stop: bool,
}

impl Validation {
    /// Create an empty (accepting) validation result.
    pub fn accept() -> Self {
        Self::default()
    }

    /// Create a rejected result with a single record-level fault.
    pub fn reject() -> Self {
        Self {
            errors: vec![ValidationError(record_fault(RULE_FAULT))],
            stop: false,
        }
    }

    /// Add a record-level fault (no field path).
    pub fn error(&mut self, code: WireFaultCode) -> &mut Self {
        self.errors.push(ValidationError(record_fault(code)));
        self
    }

    /// Add a field-bound fault at `path` under repo scope `repo`.
    pub fn field_error(&mut self, repo: u64, path: &IdPath, code: WireFaultCode) -> &mut Self {
        self.errors
            .push(ValidationError(field_fault(repo, path, code)));
        self
    }

    /// Add a prebuilt field fault.
    pub fn field_fault_error(&mut self, fault: WireFault) -> &mut Self {
        self.errors.push(ValidationError(fault));
        self
    }

    /// Request the engine to stop after this validator.
    pub fn stop(&mut self) -> &mut Self {
        self.stop = true;
        self
    }

    /// Whether this result has no errors (the write is accepted).
    pub fn is_ok(&self) -> bool {
        self.errors.is_empty()
    }
}

/// Encode a [`Validation`] to the [`QueryValue`] Map form consumed by
/// `decode_validation_result`.
///
/// Produces `{ "errors": List<err>, "stop": Bool }` where each `<err>` is
/// either `Map { "code": Str, "field": List<Str> }` (when the fault carries a
/// field path) or `Map { "code": Str }` (record-level). Path segments are
/// spelled through `spell` (the repo interner adapter); a segment that cannot
/// be spelled makes the whole encoding fail — the caller surfaces that as an
/// invocation error rather than emitting an unresolvable guest name.
pub fn validation_to_query_value(
    v: &Validation,
    spell: &dyn Fn(FieldId) -> Option<String>,
) -> Result<QueryValue, String> {
    let mut error_list = Vec::with_capacity(v.errors.len());
    for e in &v.errors {
        let mut entries = new_map();
        let code = match e.0.code {
            WireFaultCode::UniqueViolation => "unique_violation",
            WireFaultCode::FkViolation => "fk_violation",
            _ => "validation",
        };
        if let Some(path) = &e.0.path {
            let mut segments = Vec::with_capacity(path.segments().len());
            for id in path.segments() {
                match spell(*id) {
                    Some(s) => segments.push(QueryValue::Str(s)),
                    None => return Err("field segment not in repo dictionary".to_string()),
                }
            }
            entries.insert("field".to_string(), QueryValue::List(segments));
        }
        entries.insert("code".to_string(), QueryValue::Str(code.to_string()));
        error_list.push(QueryValue::Map(entries));
    }

    let mut root = new_map();
    root.insert("errors".to_string(), QueryValue::List(error_list));
    root.insert("stop".to_string(), QueryValue::Bool(v.stop));
    Ok(QueryValue::Map(root))
}
