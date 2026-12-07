//! Hostile-input tests for `RecordId::from_str` and `RecordId::try_from_bytes`
//! (src/types/ids/record_id.rs:139, :170).
//!
//! Red oracle kept deliberately (suspected production defect):
//! - `from_str` (record_id.rs:170) delegates to `base::decode16`, which has
//!   no input length cap, so client-supplied 100k / 1M char ids burn CPU
//!   (superlinear base-x decode in src/types/basic/base.rs:21) before the
//!   refusal. The watchdog tests below are RED unless the refusal lands
//!   within 2 s.
//!
//! `RecordIdError` is a single-variant `#[error(transparent)]` wrapper over
//! the private `Base58Error` field, so the inner variant is not nameable
//! from tests; the observable variant signal is its Display text.

use crate::types::record_id::RecordId;
use std::str::FromStr;

use super::prng::XorShift64Star;
use super::support::{input_hex, refusal_class, run_case};

/// Characters outside the base58 alphabet a client may send. Raw 0xff bytes
/// are not representable in `&str`; U+00FF is the character a client can
/// actually transmit in a string.
const OUTSIDE_CHARS: [char; 10] = ['\0', '0', 'O', 'I', 'l', '+', '/', ' ', '\t', '\u{ff}'];

fn seed_ids() -> Vec<RecordId> {
    let mut ids = vec![RecordId::system("shamir"), RecordId::system("x")];
    for seq in 0u32..6 {
        ids.push(RecordId::from_ts_seq(1_769_817_600_000_000, seq));
    }
    ids
}

#[test]
fn try_from_bytes_refuses_every_length_other_than_16() {
    for seed in seed_ids() {
        let raw = *seed.as_bytes();
        for len in 0usize..=32 {
            let mut bytes = Vec::with_capacity(32);
            bytes.extend_from_slice(&raw);
            // Filler bytes are cycled from the crate's own seed, never
            // fabricated constants.
            while bytes.len() < len {
                bytes.push(raw[bytes.len() % 16]);
            }
            bytes.truncate(len);
            let diag = input_hex(&bytes);
            run_case("try_from_bytes_length_gate", diag, move || {
                let parsed = RecordId::try_from_bytes(&bytes);
                if len == 16 {
                    let id =
                        parsed.expect("16-byte seed must parse (try_from_bytes returned None)");
                    assert_eq!(id.as_bytes(), &raw, "16-byte slice must round-trip");
                } else {
                    assert!(
                        parsed.is_none(),
                        "length {len} must be refused by try_from_bytes"
                    );
                }
                Ok(())
            });
        }
    }
}

#[test]
fn try_from_bytes_single_byte_mutations() {
    // For every producer-generated 16-byte seed, every offset and the
    // replacement bytes 00, ff, 7f, 80 (skipped when equal to the original),
    // the parser must return SOME carrying EXACTLY the mutated 16 bytes.
    const REPLACEMENTS: [u8; 4] = [0x00, 0xff, 0x7f, 0x80];
    for seed in seed_ids() {
        let raw = *seed.as_bytes();
        for offset in 0usize..16 {
            for &b in &REPLACEMENTS {
                if raw[offset] == b {
                    continue;
                }
                let mut mutated = raw;
                mutated[offset] = b;
                let diag = input_hex(&mutated);
                let name = format!("try_from_bytes_off_{offset}_byte_{b:02x}");
                run_case(&name, diag, move || {
                    let parsed = RecordId::try_from_bytes(&mutated);
                    let id = parsed
                        .expect("16-byte mutated slice must parse (try_from_bytes returned None)");
                    assert_eq!(
                        id.as_bytes(),
                        &mutated,
                        "offset {offset} replacement {b:#04x}: returned value is not the mutated input"
                    );
                    Ok(())
                });
            }
        }
    }
}

#[test]
fn from_str_refuses_outside_alphabet_and_empty() {
    let seeds: Vec<String> = seed_ids().iter().map(|id| id.to_string()).collect();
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
                "from_str_outside_alphabet_ch_{}{}",
                ch.escape_default(),
                offset.map(|o| format!("_off_{o}")).unwrap_or_default()
            );
            let detail = format!("outside-alphabet char {ch:?}{at}");
            run_case(&name, diag, move || {
                match RecordId::from_str(&input) {
                    Ok(id) => panic!("{detail}: expected refusal, got Ok {id}"),
                    Err(e) => assert_eq!(
                        refusal_class(&e),
                        "decode",
                        "{detail}: wrong refusal class for '{}'",
                        input.chars().take(64).collect::<String>()
                    ),
                }
                Ok(())
            });
        }
    }
    // The empty string decodes to zero bytes, so the length gate refuses it.
    run_case("from_str_empty", input_hex(b""), || {
        match RecordId::from_str("") {
            Ok(id) => panic!("empty string accepted, got Ok {id}"),
            Err(e) => assert_eq!(refusal_class(&e), "length", "wrong refusal class"),
        }
        Ok(())
    });
}

#[test]
fn from_str_prints_back_identical_text() {
    for seed in seed_ids() {
        let bytes = *seed.as_bytes();
        let input = seed.to_string();
        let diag = input_hex(input.as_bytes());
        run_case("canonical_print_back", diag, move || {
            let parsed =
                RecordId::from_str(&input).unwrap_or_else(|e| panic!("crate seed must parse: {e}"));
            assert_eq!(
                parsed.as_bytes(),
                &bytes,
                "parsed id bytes differ from seed"
            );
            assert_eq!(
                parsed.to_string(),
                input,
                "accepted id must print back the IDENTICAL text"
            );
            Ok(())
        });
    }
}

#[test]
fn canonical_form_second_text_oracle() {
    // RED-IF-FIRED ORACLE: base58 leading '1's stand for leading zero bytes,
    // so a text with a different number of leading '1's that still decodes
    // to exactly 16 bytes would be a SECOND text for the same id. Any
    // accepted variant must (a) print back to ITSELF and (b) never equal the
    // seed id unless the text IS the seed's own canonical text. If (b)
    // fires, that is the two-texts finding. Code analysis (base-x decode is
    // injective, and the 16-byte gate pins the leading-'1' count to the
    // value's leading zero bytes) predicts these variants are all refused;
    // the test stays as the standing oracle.
    for seed in seed_ids() {
        let canonical = seed.to_string();
        let mut variants: Vec<String> = Vec::new();
        variants.push(format!("1{canonical}"));
        if let Some(text) = canonical.strip_prefix('1') {
            variants.push(text.to_string());
        }
        for variant in variants {
            // Per-variant owned copies: the `move` closure must not consume
            // the loop's `seed` on the first iteration.
            let seed_case = seed;
            let canonical = canonical.clone();
            let diag = input_hex(variant.as_bytes());
            let name = format!(
                "second_text_len_{}_lead1_{}",
                variant.len(),
                variant.chars().take_while(|&c| c == '1').count()
            );
            run_case(&name, diag, move || {
                if let Ok(id) = RecordId::from_str(&variant) {
                    assert_eq!(
                        id.to_string(),
                        variant,
                        "accepted variant is not its own canonical print-back"
                    );
                    assert!(
                        id != seed_case || variant == canonical,
                        "variant '{variant}' decodes to the seed id but prints '{}': two texts for one id",
                        id
                    );
                } else if let Err(e) = RecordId::from_str(&variant) {
                    assert_eq!(
                        refusal_class(&e),
                        "length",
                        "valid-alphabet variant must be refused only as a typed length refusal, got {e}"
                    );
                }
                Ok(())
            });
        }
    }
}

#[test]
fn from_str_long_input_watchdog_100k() {
    // RED ORACLE: see module comment (no length pre-check before decode).
    let text = "z".repeat(100_000);
    let diag = input_hex(text.as_bytes());
    run_case("from_str_100k", diag, move || {
        match RecordId::from_str(&text) {
            Err(e) => assert_eq!(refusal_class(&e), "length", "wrong refusal class"),
            Ok(id) => panic!("100k-char id accepted: {id}"),
        }
        Ok(())
    });
}

#[test]
fn from_str_long_input_watchdog_1m() {
    // RED ORACLE: same finding at 1M chars.
    let text = "z".repeat(1_000_000);
    let diag = input_hex(text.as_bytes());
    run_case("from_str_1m", diag, move || {
        match RecordId::from_str(&text) {
            Err(e) => assert_eq!(refusal_class(&e), "length", "wrong refusal class"),
            Ok(id) => panic!("1M-char id accepted: {id}"),
        }
        Ok(())
    });
}

#[test]
fn refusals_are_deterministic_and_valid_parse_unchanged() {
    // These parsers are STATELESS: there is no published state to observe.
    // Each hostile input is its own watchdog case checking refusal
    // determinism (two parses of the same input), then valid parsing is
    // re-checked after the burst.
    let seeds: Vec<String> = seed_ids().iter().map(|id| id.to_string()).collect();
    let mut rng = XorShift64Star::new(0xB1D5_E5E5_2164_0300);
    let mut hostile: Vec<String> = Vec::new();
    for _ in 0..200 {
        let len = rng.below(64);
        let mut text = String::with_capacity(len);
        for _ in 0..len {
            text.push(match rng.below(3) {
                0 => '0',
                1 => '\0',
                _ => '/',
            });
        }
        hostile.push(text);
    }
    for (index, text) in hostile.into_iter().enumerate() {
        let input = text;
        let diag = input_hex(input.as_bytes());
        let name = format!("refusal_determinism_case_{index}");
        run_case(&name, diag, move || {
            let first = match RecordId::from_str(&input).err() {
                Some(e) => e,
                None => panic!("generated hostile string must be refused"),
            };
            let second = match RecordId::from_str(&input).err() {
                Some(e) => e,
                None => panic!("generated hostile string must be refused on repeat"),
            };
            assert_eq!(
                refusal_class(&first),
                refusal_class(&second),
                "refusal class not deterministic for '{}'",
                input.chars().take(64).collect::<String>()
            );
            assert_eq!(
                first.to_string(),
                second.to_string(),
                "refusal text not deterministic"
            );
            Ok(())
        });
    }
    for seed in seeds {
        let input = seed;
        let diag = input_hex(input.as_bytes());
        run_case("valid_parse_after_refusals", diag, move || {
            let parsed = RecordId::from_str(&input)
                .unwrap_or_else(|e| panic!("valid seed must still parse: {e}"));
            assert_eq!(
                parsed.to_string(),
                input,
                "valid parsing changed after a burst of refusals"
            );
            Ok(())
        });
    }
}
