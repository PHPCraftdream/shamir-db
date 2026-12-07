//! Hostile-input tests for `base::decode` / `base::decode16`
//! (base58btc grammar on untrusted strings).
//!
//! Seeds come only from this crate's own producers (`RecordId::system`,
//! `RecordId::from_ts_seq` plus its own `base::encode`). Every generated
//! case is an individually named `run_case` watchdog case whose diagnostic
//! is the hex of the ACTUAL tested input.
//!
//! RED oracle kept deliberately (suspected production defect, never
//! weakened): `decode` (src/types/basic/base.rs:21) has no project
//! input-length cap and the base-x decode cost grows superlinearly with
//! input length, so the long-input tests are RED unless the refusal happens
//! within the watchdog (a length pre-check would make them instant).
//!
//! Truthfulness note: all inputs are `&str`; the string parser can never see
//! raw non-UTF-8 bytes such as 0xff, only the U+00FF character.

use crate::types::base::{self, Base58Error};
use crate::types::record_id::RecordId;
use std::str::FromStr;

use super::prng::XorShift64Star;
use super::support::{expected_class, input_hex, refusal_class, run_case};

/// Characters outside the base58btc alphabet (hostile replacements). Raw
/// 0xff/0x80 bytes are not representable in `&str`; these are the nearest
/// characters an anonymous client can send.
const OUTSIDE_CHARS: [char; 8] = ['\0', '0', 'O', 'I', 'l', '+', '/', '\u{ff}'];

/// Deterministic seeds produced by this crate's own generators/encoder.
fn seed_ids() -> Vec<RecordId> {
    let mut ids = vec![RecordId::system("shamir"), RecordId::system("x")];
    for seq in 0u32..6 {
        ids.push(RecordId::from_ts_seq(1_769_817_600_000_000, seq));
    }
    ids
}

fn seed_texts() -> Vec<String> {
    seed_ids().iter().map(|id| id.to_string()).collect()
}

/// Valid base58 characters, harvested from the crate's own encoder output
/// (never hand-typed).
fn alphabet_from_seeds() -> Vec<char> {
    let mut chars: Vec<char> = seed_texts().concat().chars().collect();
    chars.sort_unstable();
    chars.dedup();
    chars
}

fn is_decode_error(e: &Base58Error) -> bool {
    matches!(e, Base58Error::DecodeError(_))
}

fn is_length_error(e: &Base58Error) -> bool {
    matches!(
        e,
        Base58Error::InvalidLength {
            expected: 16,
            actual: _
        }
    )
}

/// Asserts an accepted 16-byte value is stable and canonically printed back:
/// the crate's own encoder re-encodes it to a text that decodes again to the
/// identical value, and `from_str` prints the accepted text unchanged.
fn assert_accept_stable(value: [u8; 16], seen: &str) {
    let re_encoded = base::encode(&value);
    let again = base::decode16(&re_encoded)
        .unwrap_or_else(|e| panic!("accepted value from '{seen}' failed re-decode: {e:?}"));
    assert_eq!(
        again, value,
        "accepted value from '{seen}' is not stable under re-encode"
    );
    let printed = RecordId::from_str(seen)
        .unwrap_or_else(|e| panic!("accepted text '{seen}' failed from_str: {e}"));
    assert_eq!(
        printed.as_bytes(),
        &value,
        "accepted text '{seen}' decodes differently through from_str"
    );
    assert_eq!(
        printed.to_string(),
        seen,
        "accepted text '{seen}' does not print back identically"
    );
}

fn assert_decode16_error(text: &str, expected: fn(&Base58Error) -> bool, case: &str) {
    match base::decode16(text) {
        Ok(value) => panic!("{case}: expected refusal, got Ok {}", base::encode(&value)),
        Err(e) => {
            assert!(
                expected(&e),
                "{case}: wrong refusal variant {e:?} for input '{}'",
                text.chars().take(64).collect::<String>()
            );
            // from_str must refuse the same input with the matching class.
            match RecordId::from_str(text) {
                Ok(id) => panic!(
                    "{case}: decode16 refused but from_str accepted {id} for '{}'",
                    text.chars().take(64).collect::<String>()
                ),
                Err(re) => assert_eq!(
                    refusal_class(&re),
                    expected_class(&e),
                    "{case}: from_str refusal class mismatch for '{}'",
                    text.chars().take(64).collect::<String>()
                ),
            }
        }
    }
}

#[test]
fn accepted_seed_control_roundtrip() {
    for seed in seed_ids() {
        let bytes = *seed.as_bytes();
        let input = seed.to_string();
        let diag = input_hex(input.as_bytes());
        run_case("accepted_seed_control", diag, move || {
            // decode(encode(bytes)) == bytes, compared as DECODED VALUES.
            let re_encoded = base::encode(&bytes);
            let decoded = base::decode(&re_encoded)
                .unwrap_or_else(|e| panic!("crate seed bytes failed decode: {e:?}"));
            assert_eq!(
                decoded, bytes,
                "decode(encode(seed bytes)) != seed bytes for the crate's own seed"
            );
            // decode16 on the crate's own printed text.
            let value = base::decode16(&input)
                .unwrap_or_else(|e| panic!("crate seed text must decode16: {e:?}"));
            assert_eq!(value, bytes, "decode16(seed text) != seed bytes");
            assert_eq!(
                base::encode(&value),
                input,
                "crate encoder is not canonical for its own seed"
            );
            Ok(())
        });
    }
}

#[test]
fn outside_alphabet_refused() {
    let seeds = seed_texts();
    for ch in OUTSIDE_CHARS {
        let mut cases: Vec<(String, Option<usize>)> = vec![(ch.to_string(), None)];
        for seed in &seeds {
            for offset in [0usize, seed.len() / 2, seed.len()] {
                let mut text = seed.clone();
                text.insert(offset, ch);
                cases.push((text, Some(offset)));
            }
        }
        for (text, offset) in cases {
            let input = text;
            let diag = input_hex(input.as_bytes());
            let at = offset
                .map(|o| format!(" at offset {o}"))
                .unwrap_or_default();
            let name = format!(
                "outside_alphabet_ch_{}{}",
                ch.escape_default(),
                offset.map(|o| format!("_off_{o}")).unwrap_or_default()
            );
            let detail = format!("outside-alphabet char {ch:?}{at}");
            run_case(&name, diag, move || {
                // DIRECT decode oracle: an outside-alphabet char must be a
                // DecodeError for base::decode too (not a length refusal).
                match base::decode(&input) {
                    Ok(bytes) => {
                        panic!("{detail}: base::decode accepted outside-alphabet input ({bytes:?})")
                    }
                    Err(e) => assert!(
                        is_decode_error(&e),
                        "{detail}: base::decode refused with unexpected variant {e:?}"
                    ),
                }
                assert_decode16_error(&input, is_decode_error, &detail);
                Ok(())
            });
        }
    }
}

#[test]
fn decoded_length_must_be_exactly_16() {
    // The empty string decodes to zero bytes: the length gate must refuse it
    // with the exact actual length.
    run_case("length_gate_empty", input_hex(b""), || {
        // DIRECT decode oracle: base::decode("") must be the empty vector.
        assert_eq!(
            base::decode(""),
            Ok(Vec::new()),
            "base::decode(\"\") must be Ok(Vec::new())"
        );
        match base::decode16("") {
            Err(Base58Error::InvalidLength {
                expected: 16,
                actual,
            }) => assert_eq!(actual, 0, "empty input must report actual length 0"),
            other => panic!("empty input must be a length refusal, got {other:?}"),
        }
        match RecordId::from_str("") {
            Ok(id) => panic!("empty string accepted by from_str, got Ok {id}"),
            Err(e) => assert_eq!(
                refusal_class(&e),
                "length",
                "empty string must be a from_str length refusal"
            ),
        }
        Ok(())
    });
    // Every proper prefix of every seed is its own watchdog case: refusal
    // must be the length variant; a rare accepted prefix (numerically still
    // 16 bytes) must be stable and canonically printed back.
    for seed in seed_texts() {
        for end in 1..seed.len() {
            let prefix = seed[..end].to_string();
            let diag = input_hex(prefix.as_bytes());
            let name = format!("length_gate_prefix_len_{end}");
            run_case(&name, diag, move || {
                // Single exhaustive match over both oracles so every
                // outcome pair is classified exactly once, with no
                // duplicate decode and no unreachable assertion.
                match (base::decode16(&prefix), base::decode(&prefix)) {
                    (Ok(value), Ok(bytes)) => {
                        assert_eq!(
                            value.as_slice(),
                            bytes.as_slice(),
                            "prefix of length {end}: decode16 and direct decode disagree"
                        );
                        assert_accept_stable(value, &prefix);
                    }
                    (Err(e), Ok(bytes)) => {
                        assert!(
                            is_length_error(&e),
                            "prefix of length {end} refused with wrong variant {e:?}"
                        );
                        assert_ne!(
                            bytes.len(),
                            16,
                            "prefix of length {end}: decode16 InvalidLength but direct decode gave 16 bytes"
                        );
                        // from_str must agree: refusal with the same class.
                        match RecordId::from_str(&prefix) {
                            Ok(id) => panic!(
                                "prefix of length {end}: decode16 refused but from_str accepted {id}"
                            ),
                            Err(re) => assert_eq!(
                                refusal_class(&re),
                                expected_class(&e),
                                "prefix of length {end}: from_str refusal class mismatch"
                            ),
                        }
                    }
                    (Err(e), Err(de)) => {
                        assert!(
                            is_decode_error(&e) && is_decode_error(&de),
                            "prefix of length {end}: decode error pair mismatch {e:?} / {de:?}"
                        );
                        // from_str must agree: decode refusal with the same class.
                        match RecordId::from_str(&prefix) {
                            Ok(id) => panic!(
                                "prefix of length {end}: decode16 refused but from_str accepted {id}"
                            ),
                            Err(re) => assert_eq!(
                                refusal_class(&re),
                                expected_class(&e),
                                "prefix of length {end}: from_str refusal class mismatch"
                            ),
                        }
                    }
                    (Ok(value), Err(de)) => panic!(
                        "prefix of length {end}: decode16 accepted {value:?} but direct decode refused {de:?}"
                    ),
                }
                Ok(())
            });
        }
    }
}

#[test]
fn single_replacement_refused_or_stable() {
    let seeds = seed_texts();
    let mut replacement_chars = OUTSIDE_CHARS.to_vec();
    replacement_chars.push('\u{7f}');
    replacement_chars.push('\u{80}');
    replacement_chars.extend(['1', 'z', '9']);
    for seed in seeds {
        for offset in 0..seed.len() {
            for &ch in &replacement_chars {
                // Brief: no-op flips are forbidden. Skip when the replacement
                // character is identical to the current ASCII seed byte at
                // this offset (checked only for ASCII chars, so non-ASCII
                // chars can never alias a raw byte).
                if ch.is_ascii() && seed.as_bytes()[offset] == ch as u8 {
                    continue;
                }
                let mut text = seed.clone();
                text.replace_range(offset..offset + 1, &ch.to_string());
                let diag = input_hex(text.as_bytes());
                let name = format!("replace_off_{offset}_ch_{:?}", ch.escape_default());
                let detail = format!("replacement at offset {offset} with {ch:?}");
                run_case(&name, diag, move || {
                    let direct = base::decode(&text);
                    match base::decode16(&text) {
                        Ok(value) => {
                            // In-alphabet replacements may legitimately yield
                            // a different valid id (no checksum): inherent,
                            // not a defect. What must hold is value stability,
                            // agreement with the direct decode oracle (inputs
                            // are short; decoding twice is cheap and keeps
                            // the watchdog meaningful), and the canonical
                            // print-back of the accepted text (from_str
                            // prints the input identically).
                            let bytes = direct.unwrap_or_else(|e| {
                                panic!("{detail}: decode16 accepted but base::decode refused {e:?}")
                            });
                            assert_eq!(
                                value.as_slice(),
                                bytes.as_slice(),
                                "{detail}: base::decode disagrees with decode16 on accepted text"
                            );
                            assert_accept_stable(value, &text);
                        }
                        Err(e) => {
                            match (&e, &direct) {
                                (
                                    Base58Error::InvalidLength { .. },
                                    Ok(bytes),
                                ) => assert_ne!(
                                    bytes.len(),
                                    16,
                                    "{detail}: base::decode accepted {bytes:?} but decode16 reported InvalidLength"
                                ),
                                (e, Ok(_)) => panic!(
                                    "{detail}: decode16 refused with {e:?} but base::decode accepted"
                                ),
                                // Exact correspondence: decode16's DecodeError
                                // must correspond to base::decode refusing with
                                // DecodeError (never a mismatched variant).
                                (_, Err(de)) => {
                                    assert!(
                                        is_decode_error(de),
                                        "{detail}: base::decode refused with unexpected variant {de:?}"
                                    );
                                    assert!(
                                        is_decode_error(&e),
                                        "{detail}: base::decode refused with DecodeError but decode16 refused with {e:?}"
                                    );
                                }
                            }
                            assert!(
                                is_decode_error(&e) || is_length_error(&e),
                                "{detail}: refused with unexpected variant {e:?}"
                            );
                            // from_str must agree with decode16.
                            match RecordId::from_str(&text) {
                                Ok(id) => {
                                    panic!("{detail}: decode16 refused but from_str accepted {id}")
                                }
                                Err(re) => assert_eq!(
                                    refusal_class(&re),
                                    expected_class(&e),
                                    "{detail}: from_str refusal class mismatch"
                                ),
                            }
                        }
                    }
                    Ok(())
                });
            }
        }
    }
}

#[test]
fn pseudo_random_strings_all_outcomes_asserted() {
    // N=600 fixed-seed cases, each an individual watchdog case.
    const N: usize = 600;
    let mut rng = XorShift64Star::new(0x5EED_2164_300F_00BA);
    let mut pool = alphabet_from_seeds();
    pool.extend(OUTSIDE_CHARS);
    pool.push('\u{7f}');
    pool.push('\u{80}');
    pool.push('\u{e9}');
    for case in 0..N {
        let len = rng.below(49);
        let mut text = String::with_capacity(len);
        for _ in 0..len {
            text.push(*rng.pick(&pool));
        }
        let input = text;
        let diag = input_hex(input.as_bytes());
        let name = format!("pseudo_random_case_{case}");
        let detail = format!("pseudo-random case {case}");
        run_case(&name, diag, move || {
            // DIRECT decode oracle (inputs are <=48 chars; decoding twice is
            // cheap): the documented correspondence between decode and
            // decode16 must hold for every outcome.
            let decoded = base::decode(&input);
            match base::decode16(&input) {
                Ok(value) => {
                    assert_eq!(
                        decoded.as_deref(),
                        Ok(value.as_slice()),
                        "{detail}: base::decode disagrees with decode16"
                    );
                    assert_accept_stable(value, &input);
                    let printed = RecordId::from_str(&input)
                        .unwrap_or_else(|e| panic!("{detail}: accepted text failed from_str: {e}"));
                    assert_eq!(
                        printed.to_string(),
                        input,
                        "{detail}: accepted text is not its own canonical print-back"
                    );
                }
                Err(e) => {
                    assert!(
                        is_decode_error(&e) || is_length_error(&e),
                        "{detail}: unexpected refusal variant {e:?}"
                    );
                    match decoded {
                        Ok(bytes) => {
                            // decode16's InvalidLength corresponds to
                            // base::decode succeeding with non-16 length.
                            assert!(
                                is_length_error(&e) && bytes.len() != 16,
                                "{detail}: base::decode outcome inconsistent with decode16 refusal"
                            );
                        }
                        Err(de) => assert!(
                            is_decode_error(&de) && is_decode_error(&e),
                            "{detail}: base::decode outcome inconsistent with decode16 refusal"
                        ),
                    }
                }
            }
            Ok(())
        });
    }
}

#[test]
fn long_input_refused_within_watchdog_100k() {
    // RED ORACLE / FINDING: src/types/basic/base.rs:21 `decode` has no input
    // length cap and the base-x decode cost grows superlinearly with the
    // input, so a client-supplied 100k-char id burns CPU before the length
    // refusal at base.rs:26-32. A length pre-check would make this instant.
    // NOTE (coverage gap, stated deliberately): the two long-input tests below
    // exercise base::decode16 only. Calling base::decode on 100k/1M inputs as
    // well would double the superlinear work per watchdog case and make the
    // RED-oracle timing misleading; direct base::decode on such long inputs
    // therefore remains UNVERIFIED here.
    let text = "z".repeat(100_000);
    let diag = input_hex(text.as_bytes());
    run_case("long_input_100k", diag, move || {
        assert_decode16_error(&text, is_length_error, "100k-char base58 string");
        Ok(())
    });
}

#[test]
fn long_input_refused_within_watchdog_1m() {
    // Same finding as `long_input_refused_within_watchdog_100k`, at 1M chars.
    let text = "z".repeat(1_000_000);
    let diag = input_hex(text.as_bytes());
    run_case("long_input_1m", diag, move || {
        assert_decode16_error(&text, is_length_error, "1M-char base58 string");
        Ok(())
    });
}

#[test]
fn leading_ones_inflate_refused_fast() {
    // All-'1' input decodes (cheaply) to that many zero bytes; the length
    // gate must still refuse with the exact actual length.
    let text = "1".repeat(1_000_000);
    let diag = input_hex(text.as_bytes());
    run_case("leading_ones_1m", diag, move || {
        match base::decode16(&text) {
            Err(Base58Error::InvalidLength {
                expected: 16,
                actual,
            }) => assert_eq!(actual, 1_000_000, "wrong reported actual length"),
            other => panic!("all-ones input must be a length refusal, got {other:?}"),
        }
        Ok(())
    });
}
