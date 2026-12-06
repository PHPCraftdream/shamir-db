//! Edge-input coverage split out of the mutation matrix: empty input and
//! proper prefixes of accept seeds stay typed, and deterministic
//! pseudo-random byte strings are split-stable and Hyper-agreeing in the
//! accept direction. Reuses the matrix helpers and oracles unchanged; the
//! accepted/red oracles (typed verdicts, decoded-value agreement,
//! scanner-accept implies Hyper-serves) are preserved exactly.

use super::matrix_tests::{
    assert_served_matches_decoded, contiguous_framing, contiguous_verdict, expected_decoded,
    seed_pool, split_verdict, watchdog,
};
use super::support::{case_failure, drive_hyper, ParsedOutcome, Xorshift};
use crate::framing::scanner::Verdict;

/// Empty input and every proper prefix of every accept seed must produce a
/// typed NeedMore or (once the full head is present) an accepted head —
/// never a refusal, and framing must only be reported when complete.
///
/// This case is fully synchronous: the watchdog only fires at await points
/// and can never preempt these CPU-only loops; they are bounded by
/// construction, so no async watchdog wrapper applies here.
#[test]
fn empty_and_every_proper_prefix_is_typed_incomplete_or_accepted() {
    let empty: [u8; 0] = [];
    assert_eq!(
        contiguous_verdict(&empty),
        Verdict::NeedMore,
        "{}",
        case_failure(
            "empty-input",
            None,
            &empty,
            "empty input must be typed NeedMore, never a refusal"
        )
    );
    for (name, model) in seed_pool() {
        let wire = model.encode();
        for split in 0..wire.len() {
            let (verdict, framing) = contiguous_framing(&wire[..split]);
            assert!(
                matches!(verdict, Verdict::NeedMore | Verdict::Complete),
                "{}",
                case_failure(
                    name,
                    Some(split),
                    &wire,
                    "proper prefix must be NeedMore or Complete, never a refusal"
                )
            );
            assert_eq!(
                framing.is_some(),
                verdict == Verdict::Complete,
                "{}",
                case_failure(
                    name,
                    Some(split),
                    &wire,
                    "framing must be reported only when complete"
                )
            );
            // Feeding the remainder must always complete the accepted seed.
            assert_eq!(
                split_verdict(&wire[..split], &wire[split..]),
                Verdict::Complete,
                "{}",
                case_failure(
                    name,
                    Some(split),
                    &wire,
                    "completing the feed must accept the seed"
                )
            );
        }
    }
}

/// Deterministic pseudo-random byte strings (not mutations of a seed) are
/// typed by the scanner and split-stable; a bounded subset is cross-checked
/// against Hyper in the accept direction (scanner accepts implies Hyper
/// serves). Printable ASCII keeps the comparison meaningful because both
/// parsers agree on which token bytes are valid; refusal-direction
/// agreement on malformed bytes is covered exhaustively by the every-byte
/// mutation cross-checks in `matrix_tests.rs`.
#[tokio::test]
async fn pseudo_random_byte_strings_are_typed_split_stable_and_hyper_agreeing() {
    const LENGTHS: [usize; 2] = [64, 128];
    const ROUNDS_PER_LENGTH: usize = 16;
    const HYPER_CHECKS_PER_LENGTH: usize = 8;
    for length in LENGTHS {
        let mut randomizer = Xorshift::new(0x2145_beef ^ length as u64);
        for round in 0..ROUNDS_PER_LENGTH {
            let mut input: Vec<u8> = (0..length)
                .map(|_| b'!' + randomizer.below(94) as u8)
                .collect();
            for injection in 0..2 {
                let position = randomizer.below(input.len() + 1);
                let crlf: &[u8] = if injection == 0 { b"\r\n" } else { b"\r\n\r\n" };
                let end = position.min(input.len());
                input.splice(end..end, crlf.iter().copied());
            }
            let expected = contiguous_verdict(&input);
            assert!(
                matches!(
                    expected,
                    Verdict::NeedMore
                        | Verdict::Complete
                        | Verdict::BadRequest
                        | Verdict::TooLarge
                        | Verdict::TooManyHeaders
                ),
                "{}",
                case_failure(
                    &format!("bytes-{length}-{round}"),
                    None,
                    &input,
                    "verdict must be a typed outcome"
                )
            );
            let split = randomizer.below(input.len() + 1);
            assert_eq!(
                split_verdict(&input[..split], &input[split..]),
                expected,
                "{}",
                case_failure(
                    &format!("bytes-{length}-{round}"),
                    Some(split),
                    &input,
                    "split changed the verdict"
                )
            );
            if round < HYPER_CHECKS_PER_LENGTH && expected == Verdict::Complete {
                let outcome = watchdog(
                    &format!("bytes-{length}-{round}"),
                    &input,
                    drive_hyper(&input),
                )
                .await;
                outcome.ensure_live(&format!("bytes-{length}-{round}"), &input);
                // Decoded-value oracle: a served printable head must match
                // the values decoded from the actual bytes.
                assert_served_matches_decoded(
                    &outcome,
                    expected_decoded(&input),
                    &format!("bytes-{length}-{round}"),
                    None,
                    &input,
                );
                assert!(
                    matches!(outcome, ParsedOutcome::Served(_)),
                    "{}",
                    case_failure(
                        &format!("bytes-{length}-{round}"),
                        None,
                        &input,
                        "Hyper refused a scanner-complete printable head"
                    )
                );
            }
        }
    }
}
