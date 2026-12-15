use crate::validator::{decode_validation_result, validation_to_query_value, Validation};
use shamir_query_types::read::FieldId;
use shamir_query_types::wire::WireFaultCode;
use shamir_types::types::value::QueryValue;

use crate::validator::tests::support::{interner_with, path, resolver_of};

/// Repo scope slot used by all encode fixtures.
const REPO: u64 = 2;

/// `decode(validation_to_query_value(v))` must round-trip the errors and
/// the stop flag for every variant the host encoder can produce. The
/// round trip crosses the guest ABI's named form through the dictionary
/// speller/resolver pair built from one interner.
fn assert_round_trip(v: &Validation, interner: &shamir_types::core::interner::Interner) {
    let spell = |id: FieldId| {
        interner
            .get_str(&shamir_types::core::interner::InternerKey::new(id.get()))
            .map(|s| s.to_string())
    };
    let encoded = validation_to_query_value(v, REPO, &spell).expect("all segments spellable");
    let resolve = resolver_of(interner);
    let decoded = decode_validation_result(&encoded, REPO, &resolve).unwrap();
    assert_eq!(decoded.errors, v.errors, "errors mismatch");
    assert_eq!(decoded.stop, v.stop, "stop mismatch");
}

#[test]
fn round_trip_accept() {
    let (interner, _ids) = interner_with(&[]);
    let v = Validation::accept();
    assert!(v.is_ok());
    assert_round_trip(&v, &interner);
}

#[test]
fn round_trip_single_error_record_level() {
    let (interner, _ids) = interner_with(&[]);
    let v = Validation::reject();
    assert_eq!(v.errors.len(), 1);
    // Record-level faults carry no path and no repo scope.
    assert_eq!(v.errors[0].0.path, None);
    assert_eq!(v.errors[0].0.repo, None);
    assert_eq!(v.errors[0].0.code, WireFaultCode::Validation);
    assert_round_trip(&v, &interner);
}

#[test]
fn round_trip_single_error_field_bound() {
    let (interner, ids) = interner_with(&["email"]);
    let mut v = Validation::accept();
    v.field_error(REPO, &path(&[ids[0]]), WireFaultCode::Validation);
    // Field-bound faults carry their repo scope and typed path.
    assert_eq!(v.errors[0].0.repo, Some(REPO));
    assert_eq!(v.errors[0].0.path.as_ref().unwrap().segments(), &[ids[0]]);
    assert_round_trip(&v, &interner);
}

#[test]
fn round_trip_multi_error_with_stop() {
    let (interner, ids) = interner_with(&["address", "zip"]);
    let mut v = Validation::accept();
    let zip = path(&[ids[0], ids[1]]);
    v.field_error(REPO, &zip, WireFaultCode::Validation)
        .error(WireFaultCode::Validation)
        .stop();
    assert_eq!(v.errors.len(), 2);
    assert!(v.stop);
    assert_eq!(v.errors[0].0.path, Some(zip.clone()));
    assert_eq!(v.errors[1].0.path, None);
    assert_round_trip(&v, &interner);
}

/// A segment missing from the dictionary must fail the encode — never emit
/// an unresolvable guest name.
#[test]
fn encode_fails_on_unspellable_segment() {
    let (_interner, ids) = interner_with(&["address"]);
    let mut v = Validation::accept();
    // A published field id from the fixture interner, but the speller below
    // deliberately returns `None` for it — the encode must still fail.
    let unpublished_in_speller = ids[0];
    v.field_error(
        REPO,
        &path(&[unpublished_in_speller]),
        WireFaultCode::Validation,
    );
    let spell = |_id: FieldId| -> Option<String> { None };
    assert!(validation_to_query_value(&v, REPO, &spell).is_err());
}

/// Known guest code spellings round-trip to their typed codes: the encoder
/// emits the fixed spellings `"unique_violation"` / `"fk_violation"` and the
/// decoder maps exactly those strings back to
/// `UniqueViolation` / `FkViolation`, alongside the typed path and the
/// caller repo scope (re-stamped from the decode argument — the guest shape
/// carries no repo field).
#[test]
fn round_trip_unique_and_fk_codes() {
    let (interner, ids) = interner_with(&["owner_id", "parent_id"]);
    let mut v = Validation::accept();
    v.field_error(REPO, &path(&[ids[0]]), WireFaultCode::UniqueViolation);
    v.field_error(REPO, &path(&[ids[1]]), WireFaultCode::FkViolation);
    assert_eq!(v.errors[0].0.code, WireFaultCode::UniqueViolation);
    assert_eq!(v.errors[1].0.code, WireFaultCode::FkViolation);
    assert_round_trip(&v, &interner);
    // Explicit decoded-side assertions: typed codes AND typed path + repo.
    let spell = |id: FieldId| {
        interner
            .get_str(&shamir_types::core::interner::InternerKey::new(id.get()))
            .map(|s| s.to_string())
    };
    let encoded = validation_to_query_value(&v, REPO, &spell).unwrap();
    let decoded = decode_validation_result(&encoded, REPO, &resolver_of(&interner)).unwrap();
    assert_eq!(decoded.errors[0].0.code, WireFaultCode::UniqueViolation);
    assert_eq!(decoded.errors[1].0.code, WireFaultCode::FkViolation);
    assert_eq!(decoded.errors[0].0.repo, Some(REPO));
    assert_eq!(decoded.errors[1].0.repo, Some(REPO));
    assert_eq!(
        decoded.errors[0].0.path.as_ref().unwrap().segments(),
        &[ids[0]]
    );
    assert_eq!(
        decoded.errors[1].0.path.as_ref().unwrap().segments(),
        &[ids[1]]
    );
}

/// A decode that hands back a DIFFERENT caller repo still resolves paths
/// against its own dictionary but stamps its own repo slot — repo scope is
/// the decode caller's invocation scope, never guest-supplied.
#[test]
fn decode_stamps_its_own_caller_repo() {
    let (interner, ids) = interner_with(&["email"]);
    let mut v = Validation::accept();
    v.field_error(REPO, &path(&[ids[0]]), WireFaultCode::Validation);
    let spell = |id: FieldId| {
        interner
            .get_str(&shamir_types::core::interner::InternerKey::new(id.get()))
            .map(|s| s.to_string())
    };
    let encoded = validation_to_query_value(&v, REPO, &spell).unwrap();
    let other_repo = REPO + 7;
    let decoded = decode_validation_result(&encoded, other_repo, &resolver_of(&interner)).unwrap();
    assert_eq!(decoded.errors[0].0.repo, Some(other_repo));
    assert_eq!(
        decoded.errors[0].0.path.as_ref().unwrap().segments(),
        &[ids[0]]
    );
}

/// A guest code string with no known spelling folds to the fixed Validation
/// code while its typed path and caller repo survive — no invented codes.
#[test]
fn unknown_guest_code_folds_to_validation() {
    let (interner, ids) = interner_with(&["zip"]);
    let resolve = resolver_of(&interner);
    let mut m = shamir_types::types::common::new_map();
    m.insert(
        "field".to_string(),
        QueryValue::List(vec![QueryValue::Str("zip".into())]),
    );
    m.insert("code".to_string(), QueryValue::Str("mystery_code".into()));
    let encoded = QueryValue::List(vec![QueryValue::Map(m)]);
    let decoded = decode_validation_result(&encoded, REPO, &resolve).unwrap();
    assert_eq!(decoded.errors.len(), 1);
    assert_eq!(decoded.errors[0].0.code, WireFaultCode::Validation);
    assert_eq!(decoded.errors[0].0.repo, Some(REPO));
    assert_eq!(
        decoded.errors[0].0.path.as_ref().unwrap().segments(),
        &[ids[0]]
    );
}

/// A field-bound fault whose repo scope differs from the caller repo fails
/// the encode: repo provenance is verified, never silently misattributed.
#[test]
fn encode_rejects_fault_from_other_repo() {
    let (interner, ids) = interner_with(&["email"]);
    let mut v = Validation::accept();
    let other_repo = REPO + 1;
    v.field_error(other_repo, &path(&[ids[0]]), WireFaultCode::Validation);
    let spell = |id: FieldId| {
        interner
            .get_str(&shamir_types::core::interner::InternerKey::new(id.get()))
            .map(|s| s.to_string())
    };
    let err = validation_to_query_value(&v, REPO, &spell).unwrap_err();
    assert!(err.contains("repo"), "unexpected error: {err}");
}

/// A repo-less fault (Some-repo None) with a path also fails the encode —
/// a `WireFault` path without a repo scope is invalid.
#[test]
fn encode_rejects_repoless_path_fault() {
    let (interner, ids) = interner_with(&["email"]);
    let mut v = Validation::accept();
    let mut fault =
        crate::validator::encode::field_fault(REPO, &path(&[ids[0]]), WireFaultCode::Validation);
    fault.repo = None;
    v.field_fault_error(fault);
    let spell = |id: FieldId| {
        interner
            .get_str(&shamir_types::core::interner::InternerKey::new(id.get()))
            .map(|s| s.to_string())
    };
    assert!(validation_to_query_value(&v, REPO, &spell).is_err());
}
