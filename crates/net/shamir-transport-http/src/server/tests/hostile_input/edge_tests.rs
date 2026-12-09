//! Edge-input coverage split out of the mutation matrix: deterministic
//! pseudo-random byte strings are typed, split-stable and Hyper-agreeing in
//! the accept direction. Reuses the matrix helpers and oracles unchanged;
//! the accepted/red oracles (typed verdicts, decoded-value agreement) are
//! preserved exactly. (The proper prefix case moved to
//! `continuation_tests.rs`.)

use super::continuation_tests::assert_hyper_implies_scanner;
use super::matrix_tests::{
    assert_served_matches_decoded, contiguous_verdict, expected_decoded, split_verdict, watchdog,
};
use super::support::{case_failure, drive_hyper, Xorshift};
use crate::framing::scanner::Verdict;
use std::cell::Cell;

/// Deterministic pseudo-random byte strings (not mutations of a seed) are
/// typed by the scanner and split-stable; a bounded subset is cross-checked
/// against Hyper via the scanner-pre-filter implication
/// (`assert_hyper_implies_scanner`): if Hyper serves and the scanner is
/// not Complete, the case fails as a suspected defect; if the scanner is
/// Complete and Hyper refuses, the case is allowed category (c) and is
/// only counted; both refusing is ordinary. Printable
/// ASCII keeps the comparison meaningful because both
/// parsers agree on which token bytes are valid; refusal-direction
/// agreement on malformed bytes is covered exhaustively by the every-byte
/// mutation cross-checks in `continuation_tests.rs`. Every case runs inside
/// its own named 2s watchdog; a timeout cannot preempt the CPU-only scanner
/// loop, it can only notice after the loop yields or returns at the
/// `yield_now` inside each case.
#[tokio::test]
async fn pseudo_random_byte_strings_are_typed_split_stable_and_hyper_agreeing() {
    const LENGTHS: [usize; 2] = [64, 128];
    const ROUNDS_PER_LENGTH: usize = 16;
    const HYPER_CHECKS_PER_LENGTH: usize = 8;
    // Genuinely unclassifiable served heads (bytes that decode to no expected
    // head/framing) are counted, never failed; one summary line at the end.
    let hyper_refusals = Cell::new(0usize);
    let unclassified = Cell::new(0usize);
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
            let split = randomizer.below(input.len() + 1);
            let case = format!("bytes-{length}-{round}");
            watchdog(&case, &input, async {
                // CPU-only scanner batch: the watchdog cannot preempt it.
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
                    case_failure(&case, None, &input, "verdict must be a typed outcome")
                );
                assert_eq!(
                    split_verdict(&input[..split], &input[split..]),
                    expected,
                    "{}",
                    case_failure(&case, Some(split), &input, "split changed the verdict")
                );
                tokio::task::yield_now().await;
                if round < HYPER_CHECKS_PER_LENGTH {
                    let outcome = drive_hyper(&input).await;
                    outcome.ensure_live(&case, &input);
                    assert_hyper_implies_scanner(
                        &case,
                        &input,
                        None,
                        expected == Verdict::Complete,
                        &outcome,
                        &hyper_refusals,
                    );
                    // Decoded-value oracle: a served printable head must
                    // match the values decoded from the actual bytes;
                    // genuinely unclassifiable inputs are counted.
                    if assert_served_matches_decoded(
                        &outcome,
                        expected_decoded(&input),
                        &case,
                        None,
                        &input,
                    ) {
                        unclassified.set(unclassified.get() + 1);
                    }
                }
            })
            .await;
        }
    }
    println!(
        "pseudo-random-strings: unclassified decoded inputs: {}, category-(c) scanner-Complete \
         Hyper-refused cases: {}",
        unclassified.get(),
        hyper_refusals.get()
    );
}
