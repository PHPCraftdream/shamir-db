use crate::validator::{decode_validation_result, validation_to_query_value, Validation};
use shamir_query_types::read::FieldId;
use shamir_query_types::validator::ValidationError;
use shamir_query_types::wire::{WireFault, WireFaultCode};

use super::support::{interner_with, path, resolver_of};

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
    let encoded = validation_to_query_value(v, &spell).expect("all segments spellable");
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
    let unregistered = FieldId::new(9_999_999).unwrap();
    v.field_error(
        REPO,
        &path(&[ids[0], unregistered]),
        WireFaultCode::Validation,
    );
    let spell = |_id: FieldId| -> Option<String> { None };
    assert!(validation_to_query_value(&v, &spell).is_err());
}

/// The guest ABI's string-code form is lossy by contract: the guest has no
/// numeric code namespace, so a round trip preserves typed *paths* and scope
/// but folds refusal codes onto the fixed Validation code. The typed faults
/// carried by `Validation` itself keep the unique/FK codes.
#[test]
fn round_trip_unique_and_fk_codes() {
    let (interner, ids) = interner_with(&["owner_id", "parent_id"]);
    let mut v = Validation::accept();
    v.field_error(REPO, &path(&[ids[0]]), WireFaultCode::UniqueViolation);
    v.field_error(REPO, &path(&[ids[1]]), WireFaultCode::FkViolation);
    assert_eq!(v.errors[0].0.code, WireFaultCode::UniqueViolation);
    assert_eq!(v.errors[1].0.code, WireFaultCode::FkViolation);
    let spell = |id: FieldId| {
        interner
            .get_str(&shamir_types::core::interner::InternerKey::new(id.get()))
            .map(|s| s.to_string())
    };
    let encoded = validation_to_query_value(&v, &spell).unwrap();
    let resolve = resolver_of(&interner);
    let decoded = decode_validation_result(&encoded, REPO, &resolve).unwrap();
    // Paths + repo scope survive; codes fold to the fixed Validation code.
    assert_eq!(
        decoded.errors[0].0.path.as_ref().unwrap().segments(),
        &[ids[0]]
    );
    assert_eq!(
        decoded.errors[1].0.path.as_ref().unwrap().segments(),
        &[ids[1]]
    );
    assert_eq!(decoded.errors[0].0.repo, Some(REPO));
    assert_eq!(decoded.errors[0].0.code, WireFaultCode::Validation);
    assert_eq!(decoded.errors[1].0.code, WireFaultCode::Validation);
}
