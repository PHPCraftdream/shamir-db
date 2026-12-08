//! Accepted-path controls: seeded through `Validation` +
//! `validation_to_query_value`, encoded with `QueryValue::to_bytes`.
use shamir_types::types::value::QueryValue;

use crate::validator::{decode_validation_result, validation_to_query_value, Validation};

use super::harness::{guard_case, CaseCtx};

fn seed() -> Validation {
    let mut v = Validation::accept();
    v.field_error(vec!["address".into(), "zip".into()], "invalid_zip");
    v.error("missing_name");
    v.stop();
    v
}

/// The four producer seed variants (same shapes as the mutation matrix
/// seeds): passing, one error, nested field path, multi-error stop.
fn variants() -> Vec<(&'static str, Validation)> {
    let pass = Validation::accept();
    let mut one_error = Validation::accept();
    one_error.error("bad_code");
    let mut nested_path = Validation::accept();
    nested_path.field_error(vec!["a".into(), "b".into()], "bad_code");
    let mut multi_stop = Validation::accept();
    multi_stop.field_error(vec!["address".into()], "invalid_zip");
    multi_stop.error("missing_name");
    multi_stop.stop();
    vec![
        ("pass", pass),
        ("one_error", one_error),
        ("nested_path", nested_path),
        ("multi_stop", multi_stop),
    ]
}

/// Producer-seed round-trip controls for ALL FOUR seed variants: the
/// real encoder (`Validation` -> `validation_to_query_value` ->
/// `QueryValue::to_bytes`) must produce canonical bytes whose decode
/// equals the seed, and the canonical bytes must be a fixpoint of
/// decode -> re-encode. Each variant's assertions run under the
/// watchdog with the encoded bytes as case context.
#[test]
fn producer_seed_round_trip_controls_all_variants() {
    for (name, v) in variants() {
        let bytes = validation_to_query_value(&v)
            .to_bytes()
            .expect("encode")
            .to_vec();
        let expected_errors = v.errors.clone();
        let expected_stop = v.stop;
        guard_case(
            CaseCtx::new(format!("round_trip_{name}"), &bytes),
            move || {
                let qv = QueryValue::from_bytes(&bytes)
                    .map_err(|e| format!("canonical bytes must decode: {e}"))?;
                let out = decode_validation_result(&qv)
                    .map_err(|e| format!("canonical value must decode: {e}"))?;
                if out.errors != expected_errors {
                    return Err(format!(
                        "round trip errors mismatch: expected {} error(s)",
                        expected_errors.len()
                    ));
                }
                if out.stop != expected_stop {
                    return Err("round trip stop mismatch".to_string());
                }
                let rebuilt = Validation {
                    errors: out.errors.clone(),
                    stop: out.stop,
                };
                let bytes2 = validation_to_query_value(&rebuilt)
                    .to_bytes()
                    .map_err(|e| format!("re-encode failed: {e}"))?
                    .to_vec();
                if bytes2 != bytes {
                    return Err("canonical bytes are not a decode/encode fixpoint".to_string());
                }
                Ok(())
            },
        );
    }
}

/// Accepted control: decoded values compare against the producer seed.
#[test]
fn accepted_control_matches_seed() {
    let v = seed();
    let qv = validation_to_query_value(&v);
    let out = decode_validation_result(&qv).expect("seed must decode");
    assert_eq!(out.errors, v.errors, "errors mismatch");
    assert_eq!(out.stop, v.stop, "stop mismatch");
}

/// MessagePack encoder canonical control: byte-deterministic and
/// self-consistent through from_bytes.
#[test]
fn canonical_msgpack_bytes_are_deterministic() {
    let v = seed();
    let b1 = validation_to_query_value(&v)
        .to_bytes()
        .expect("encode")
        .to_vec();
    let b2 = validation_to_query_value(&v)
        .to_bytes()
        .expect("encode")
        .to_vec();
    assert_eq!(b1, b2, "encoder must be byte-deterministic");
    let qv = QueryValue::from_bytes(&b1).expect("canonical bytes must decode");
    let out = decode_validation_result(&qv).expect("canonical value must decode");
    assert_eq!(out.errors, v.errors);
    assert!(out.stop);
}

/// Accepted values satisfy decode -> encode -> decode stability and the
/// canonical encoding is a fixpoint of that round trip.
#[test]
fn accepted_decode_encode_decode_stability() {
    let v = seed();
    let bytes = validation_to_query_value(&v)
        .to_bytes()
        .expect("encode")
        .to_vec();
    let qv = QueryValue::from_bytes(&bytes).expect("decode bytes");
    let out = decode_validation_result(&qv).expect("decode outcome");
    let rebuilt = Validation {
        errors: out.errors.clone(),
        stop: out.stop,
    };
    let bytes2 = validation_to_query_value(&rebuilt)
        .to_bytes()
        .expect("re-encode")
        .to_vec();
    assert_eq!(bytes, bytes2, "canonical bytes must be a fixpoint");
    let qv2 = QueryValue::from_bytes(&bytes2).expect("re-decode bytes");
    let out2 = decode_validation_result(&qv2).expect("re-decode outcome");
    assert_eq!(out2.errors, out.errors);
    assert_eq!(out2.stop, out.stop);
}
