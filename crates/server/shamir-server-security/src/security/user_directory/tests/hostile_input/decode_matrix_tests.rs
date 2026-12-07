//! In-memory mutation matrix over the crate-produced `PersistedUser` blob
//! (the exact bytes `rmp_serde::from_slice` sees at all ten production call
//! sites): truncation, single-byte replacement and pseudo-random strings.
//! Oracle: a typed decode refusal, or an `Ok` whose decoded value is exactly
//! the seed value (verified through canonical re-encoding).

use super::case_runner::{hex_prefix, run_case};
use super::prng::{XorShift64, RANDOM_CASE_SEED};
use super::seed::{decode, seeded_directory, SeededDirectory};
use crate::user_directory::PersistedUser;

/// Replacement byte alphabet for the single-byte mutation matrix.
const REPLACE_BYTES: [u8; 4] = [0x00, 0xff, 0x7f, 0x80];
/// Number of pseudo-random byte-string cases.
const RANDOM_CASES: usize = 64;
/// Length of each pseudo-random input.
const RANDOM_INPUT_BYTES: usize = 96;

/// Decode `mutated` under the watchdog and assert the outcome: `strict`
/// cases must be typed refusals; non-strict cases may decode only to the
/// exact seed value, verified by canonical re-encoding.
fn decode_case(
    seeded: &SeededDirectory,
    mutated: Vec<u8>,
    name: &str,
    offset: usize,
    byte: u8,
    strict: bool,
) {
    let stored = seeded.damaged_bytes.clone();
    let label = name.to_string();
    run_case(name, offset, byte, &mutated.clone(), move || {
        match decode(&mutated) {
            Err(_) => {}
            Ok(value) => {
                assert!(
                    !strict,
                    "expected typed PersistedUser decode refusal: case {label} \
                     off {offset} byte {byte:#04x} input(hex, <=128): {}",
                    hex_prefix(&mutated)
                );
                let canonical = rmp_serde::to_vec_named(&value).expect("re-encode mutated decode");
                assert_eq!(
                    canonical,
                    stored,
                    "mutation decoded to a changed value: case {label} off {offset} \
                     byte {byte:#04x} input(hex, <=128): {}",
                    hex_prefix(&mutated)
                );
            }
        }
    });
}

/// Accepted-seed control: decode(encode(x)) == x as DECODED VALUES and the
/// crate encoder is canonical (re-encode reproduces the stored bytes) for
/// both seeded records.
#[test]
fn accepted_seed_control_decodes_and_is_canonical() {
    let seeded = seeded_directory();
    let damaged: PersistedUser = decode(&seeded.damaged_bytes).expect("seed decodes");
    assert_eq!(
        seeded.damaged_user_id,
        damaged.user_id_array().expect("16-byte user id")
    );
    assert_eq!(damaged.roles, vec!["reader".to_string()]);
    assert_eq!(
        rmp_serde::to_vec_named(&damaged).expect("re-encode damaged"),
        seeded.damaged_bytes,
        "encoder not canonical for the damaged seed"
    );
    let sibling: PersistedUser = decode(&seeded.sibling_bytes).expect("sibling decodes");
    assert_eq!(
        seeded.sibling_user_id,
        sibling.user_id_array().expect("16-byte user id")
    );
    assert_eq!(
        rmp_serde::to_vec_named(&sibling).expect("re-encode sibling"),
        seeded.sibling_bytes,
        "encoder not canonical for the sibling seed"
    );
}

/// The EMPTY prefix and every proper prefix of the stored bytes are typed
/// refusals: a truncated record is never accepted.
#[test]
fn prefixes_of_stored_bytes_are_typed_refusals() {
    let seeded = seeded_directory();
    decode_case(&seeded, Vec::new(), "empty-prefix", 0, 0, true);
    let length = seeded.damaged_bytes.len();
    for prefix in 1..length {
        decode_case(
            &seeded,
            seeded.damaged_bytes[..prefix].to_vec(),
            "prefix",
            prefix,
            0,
            true,
        );
    }
}

/// A single-byte replacement by 00, ff, 7f, 80 at every offset (the stored
/// blob is below the 512-byte stride threshold, so every offset runs): each
/// case is a typed refusal or decodes to the exact seed value.
#[test]
fn single_byte_replacements_refuse_or_preserve_seed_value() {
    let seeded = seeded_directory();
    let length = seeded.damaged_bytes.len();
    for offset in 0..length {
        for &byte in &REPLACE_BYTES {
            if seeded.damaged_bytes[offset] == byte {
                continue;
            }
            let mut mutated = seeded.damaged_bytes.clone();
            mutated[offset] = byte;
            decode_case(&seeded, mutated, "replace", offset, byte, false);
        }
    }
}

/// Any bytes appended after the record must be a typed refusal: the reader
/// must not silently ignore trailing bytes.
#[test]
fn trailing_bytes_after_stored_record_refuse() {
    let seeded = seeded_directory();
    let mut mutated = seeded.damaged_bytes.clone();
    mutated.push(0xff);
    decode_case(
        &seeded,
        mutated,
        "trailing",
        seeded.damaged_bytes.len(),
        0xff,
        true,
    );
}

/// N pseudo-random byte strings from the fixed-seed xorshift64 PRNG: each is
/// a typed refusal or decodes to the exact seed value.
#[test]
fn random_byte_strings_refuse_or_preserve_seed_value() {
    let seeded = seeded_directory();
    let mut rng = XorShift64::new(RANDOM_CASE_SEED);
    for index in 0..RANDOM_CASES {
        let input = rng.random_bytes(RANDOM_INPUT_BYTES);
        decode_case(&seeded, input, "random", index, 0, false);
    }
}
