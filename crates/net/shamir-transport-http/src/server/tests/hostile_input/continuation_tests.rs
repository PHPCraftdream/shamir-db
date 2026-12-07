//! Continuation of the deterministic hostile-input matrix, split out of
//! `matrix_tests.rs` to keep that file under the size ceiling: every-byte
//! replacement verdicts, over-cap head allocation bounds, random mutations
//! across splits and Hyper, the over-long chunk-size-line refusal, and the
//! proper-prefix typed-incomplete case.

use super::matrix_tests::{
    assert_served_matches_decoded, contiguous_framing, contiguous_verdict, expected_decoded,
    replacement_stride, seed_pool, split_verdict, watchdog, HOSTILE_BYTES, HYPER_RANDOM_ROUNDS,
    MAX_HEAD_BYTES, RANDOM_MUTATION_ROUNDS,
};
use super::support::{
    allocated_bytes_during, case_failure, drive_hyper, drive_hyper_split,
    first_chunk_size_line_span, parsed_framing, ArmGuard, ParsedOutcome, RequestModel, Xorshift,
    MAX_HEADERS_USED,
};
use crate::framing::guarded_io::GuardedIo;
use crate::framing::scanner::{Scanner, Verdict};
use std::cell::Cell;
use tokio::io::{duplex, AsyncReadExt, AsyncWriteExt};

/// Scanner-vs-Hyper accept/refuse implication for one Hyper outcome: Hyper
/// serving a head the scanner did not accept is a suspected production or
/// pipeline defect and fails the test; the reverse (scanner Complete but
/// Hyper refused — e.g. the guard admits high-bit targets that Hyper's
/// HTTP/1 grammar rejects) is allowed category (c) and is only counted in
/// `hyper_refusals`, never compared against actual violations.
pub(super) fn assert_hyper_implies_scanner(
    case: &str,
    input: &[u8],
    offset: Option<usize>,
    scanner_complete: bool,
    outcome: &ParsedOutcome,
    hyper_refusals: &Cell<usize>,
) {
    match outcome {
        ParsedOutcome::Served(_) => assert!(
            scanner_complete,
            "{}",
            case_failure(
                case,
                offset,
                input,
                "Hyper served a head the scanner did not accept \
                 (suspected production/pipeline defect)"
            )
        ),
        ParsedOutcome::Refused(_) if scanner_complete => {
            hyper_refusals.set(hyper_refusals.get() + 1);
        }
        _ => {}
    }
}

#[tokio::test]
async fn every_byte_replacement_yields_typed_split_stable_verdicts() {
    // Test-level counters: category (c) (scanner Complete, Hyper refused)
    // and unclassified served heads (bytes that decode to no expected
    // head/framing). Both are reported once at the end, never asserted.
    let hyper_refusals = Cell::new(0usize);
    let unclassified = Cell::new(0usize);
    for (name, model) in seed_pool() {
        let wire = model.encode();
        let stride = replacement_stride(wire.len());
        let head_end = wire
            .windows(4)
            .position(|window| window == b"\r\n\r\n")
            .expect("fixture always has a head terminator");
        for replacement in HOSTILE_BYTES {
            for offset in (0..wire.len()).step_by(stride) {
                if wire[offset] == replacement {
                    continue;
                }
                let mut mutated = wire.clone();
                mutated[offset] = replacement;
                let case = format!("{name}-byte-{replacement:#04x}-offset-{offset}");
                watchdog(&case, &mutated, async {
                    // CPU-only scanner batch: the 2s watchdog cannot preempt
                    // this loop; it can only notice after it yields/returns
                    // at the `yield_now` below.
                    let (expected, framing_seen) = contiguous_framing(&mutated);
                    // Replacements never introduce CR or LF bytes, so a
                    // destroyed head terminator legitimately stays NeedMore;
                    // every other outcome must be typed accept or refusal.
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
                            &case,
                            Some(offset),
                            &mutated,
                            "verdict must be a typed outcome"
                        )
                    );
                    for split in 0..=mutated.len() {
                        assert_eq!(
                            split_verdict(&mutated[..split], &mutated[split..]),
                            expected,
                            "{}",
                            case_failure(
                                &case,
                                Some(offset),
                                &mutated,
                                &format!(
                                    "split {split} changed the verdict for byte \
                                     {replacement:#04x}"
                                )
                            )
                        );
                    }
                    // Framing oracle: a complete scan must carry the framing
                    // independently parsed from the head, never a bare bool.
                    if expected == Verdict::Complete {
                        assert_eq!(
                            Some(framing_seen),
                            parsed_framing(&mutated),
                            "{}",
                            case_failure(
                                &case,
                                Some(offset),
                                &mutated,
                                "complete scan framing must match the independently \
                                 parsed framing"
                            )
                        );
                    }
                    tokio::task::yield_now().await;
                    // Hyper cross-check on head-region replacements, every
                    // fourth stride position. GuardedIo filters bare-LF
                    // heads, so the scanner's CRLF requirement no longer
                    // reaches bare Hyper; high-bit targets are admitted by
                    // the guard's scanner and may be refused by Hyper, which
                    // is allowed category (c) under the implication below.
                    if offset < head_end && (offset / stride).is_multiple_of(4) {
                        let original = wire[offset];
                        let crlf_replacement = original == b'\r' || original == b'\n';
                        let outcome = drive_hyper(&mutated).await;
                        outcome.ensure_live(&case, &mutated);
                        if !crlf_replacement && matches!(outcome, ParsedOutcome::Served(_)) {
                            // Decoded-value oracle: any served head must
                            // match the actual input bytes. Genuinely
                            // unclassifiable inputs are counted, not failed.
                            if assert_served_matches_decoded(
                                &outcome,
                                expected_decoded(&mutated),
                                &case,
                                Some(offset),
                                &mutated,
                            ) {
                                unclassified.set(unclassified.get() + 1);
                            }
                        }
                        assert_hyper_implies_scanner(
                            &case,
                            &mutated,
                            Some(offset),
                            expected == Verdict::Complete,
                            &outcome,
                            &hyper_refusals,
                        );
                    }
                })
                .await;
            }
        }
    }
    println!(
        "every-byte-replacement: category-(c) scanner-Complete/Hyper-refused count: {}, \
         unclassified decoded inputs: {}",
        hyper_refusals.get(),
        unclassified.get()
    );
    // Category (c) is tracked separately from actual violations, which fail
    // inside the implication helper; no count is asserted because the allowed
    // count depends on Hyper grammar.
}

/// Scanner must hit the byte cap before the head buffer grows unbounded.
/// `src/framing/scanner.rs:52-55` pushes one byte before checking
/// `len > max_bytes`, so the buffer admits at most `cap + 1` bytes; std
/// `Vec` grows geometrically (doubling was observed on CI), so cumulative
/// allocation over a feed stays below `4 * (cap + 1)` — CI observed
/// 32,760 bytes for the 8,192 cap (bound 32,772), recorded as an
/// observation, not a defect. The thread-local armed counting allocator
/// measures only the arming thread, and input/scanner are prepared before
/// arming so only the feed is counted.
#[tokio::test]
async fn over_cap_head_allocation_stays_bounded_by_the_cap() {
    const CAP: usize = MAX_HEAD_BYTES;
    let mut first_allocation: Option<usize> = None;
    for factor in [2usize, 8] {
        let mut head = Vec::with_capacity(CAP * factor);
        head.extend_from_slice(b"GET /");
        while head.len() < CAP * factor {
            head.push(b'a');
        }
        let input = head;
        let case = format!("head-allocation-{factor}x-cap");
        let recorded: Cell<Option<usize>> = Cell::new(None);
        let previous = first_allocation;
        watchdog(&case, &input, async {
            let mut scanner = Scanner::new();
            let guard = ArmGuard::arm();
            let verdict = scanner.feed(&input, CAP, MAX_HEADERS_USED);
            let allocated = allocated_bytes_during();
            drop(guard);
            // The watchdog cannot preempt the feed above; it can only
            // notice after this yield point.
            tokio::task::yield_now().await;
            assert_eq!(
                verdict,
                Verdict::TooLarge,
                "{}",
                case_failure(&case, None, &input, "over-cap head must be TooLarge")
            );
            recorded.set(Some(allocated));
        })
        .await;
        let allocated = recorded.get().expect("case recorded its allocation");
        if let Some(previous) = previous {
            assert_eq!(
                allocated,
                previous,
                "{}",
                case_failure(
                    &case,
                    None,
                    &input,
                    "allocation must be equal across input sizes (the scanner \
                     stops at cap+1 regardless of input length)"
                )
            );
        }
        assert!(
            allocated <= 4 * (CAP + 1),
            "{}",
            case_failure(
                &case,
                None,
                &input,
                &format!(
                    "allocation {allocated} exceeds the derived 4*(cap+1) = {} bound",
                    4 * (CAP + 1)
                )
            )
        );
        first_allocation = Some(allocated);
    }
}

#[tokio::test]
async fn deterministic_random_mutations_agree_across_splits_and_hyper() {
    let pool: Vec<Vec<u8>> = seed_pool()
        .iter()
        .map(|(_, model)| model.encode())
        .collect();
    let mut randomizer = Xorshift::new(0x2145_2145);
    let hyper_refusals = Cell::new(0usize);
    let unclassified = Cell::new(0usize);
    for round in 0..RANDOM_MUTATION_ROUNDS {
        let base = randomizer.below(pool.len());
        let mut input = pool[base].clone();
        let offset = randomizer.below(input.len() + 1);
        match randomizer.below(3) {
            0 if offset < input.len() => input[offset] = randomizer.hostile_byte(),
            1 => {
                input.truncate(offset);
            }
            _ => {
                input.insert(offset.min(input.len()), randomizer.hostile_byte());
            }
        }
        let split = randomizer.below(input.len() + 1);
        let case = format!("random-{round}");
        watchdog(&case, &input, async {
            // CPU-only scanner batch: the watchdog cannot preempt it and
            // only notices after the `yield_now` below.
            let expected = contiguous_verdict(&input);
            assert_eq!(
                split_verdict(&input[..split], &input[split..]),
                expected,
                "{}",
                case_failure(&case, Some(split), &input, "split changed the verdict")
            );
            tokio::task::yield_now().await;
            if round < HYPER_RANDOM_ROUNDS {
                let contiguous = drive_hyper(&input).await;
                contiguous.ensure_live(&case, &input);
                let split_outcome = drive_hyper_split(&input, split).await;
                split_outcome.ensure_live(&case, &input);
                // Decoded-value oracle for both feeds: any served head must
                // match the values decoded from the actual mutated bytes;
                // genuinely unclassifiable inputs are counted, not failed.
                let decoded = expected_decoded(&input);
                if assert_served_matches_decoded(
                    &contiguous,
                    decoded.clone(),
                    &case,
                    Some(split),
                    &input,
                ) {
                    unclassified.set(unclassified.get() + 1);
                }
                if assert_served_matches_decoded(
                    &split_outcome,
                    decoded,
                    &case,
                    Some(split),
                    &input,
                ) {
                    unclassified.set(unclassified.get() + 1);
                }
                assert_eq!(
                    matches!(contiguous, ParsedOutcome::Served(_)),
                    matches!(split_outcome, ParsedOutcome::Served(_)),
                    "{}",
                    case_failure(
                        &case,
                        Some(split),
                        &input,
                        "Hyper split classification changed"
                    )
                );
                assert_hyper_implies_scanner(
                    &case,
                    &input,
                    Some(split),
                    expected == Verdict::Complete,
                    &contiguous,
                    &hyper_refusals,
                );
                assert_hyper_implies_scanner(
                    &case,
                    &input,
                    Some(split),
                    expected == Verdict::Complete,
                    &split_outcome,
                    &hyper_refusals,
                );
            }
        })
        .await;
    }
    // Category (c) (scanner Complete, Hyper refused) and unclassified served
    // heads are tracked separately from actual violations, which fail inside
    // the implication helper and comparator; no count is asserted because the
    // allowed counts depend on Hyper grammar. One concise summary line.
    println!(
        "random-mutations: category-(c) scanner-Complete/Hyper-refused count: {}, \
         unclassified decoded inputs: {}",
        hyper_refusals.get(),
        unclassified.get()
    );
}

/// A chunk-size line longer than 128 bytes must be rejected with a typed
/// canned 400 by the guarded reader pipeline itself (guarded_io.rs:373).
/// Head and replaced line are parsed from `RequestModel::chunked` encoder
/// output and the line is replaced with 129 bytes; nothing is hand-typed.
/// No reader task is spawned: the harness writes the whole input (well
/// under the duplex capacity), drains GuardedIo reads until EOF, drops the
/// GuardedIo (releasing the server duplex half) and only then reads the
/// client response, so the harness cannot deadlock on its own stream.
#[tokio::test]
async fn guarded_io_rejects_over_long_chunk_size_line_with_a_typed_400() {
    let model = RequestModel::chunked("POST", "/shamir/v1/request", &[b"x"], &[]);
    let wire = model.encode();
    let (chunk_start, chunk_end) = first_chunk_size_line_span(&wire);
    assert_eq!(
        &wire[chunk_start..chunk_end],
        b"1\r\n",
        "{}",
        case_failure(
            "chunk-size-line-129",
            Some(chunk_start),
            &wire,
            "the parsed chunk-size line must be the single-byte chunk control"
        )
    );
    let mut case_input = wire[..chunk_start].to_vec();
    // 129 bytes with no CRLF: one byte past the chunk-size line cap.
    case_input.extend_from_slice(&[b'f'; 129]);
    let watchdog_input = case_input.clone();
    let response = watchdog("chunk-size-line-129", &watchdog_input, async {
        let (mut client, server) = duplex(4096);
        let (_hold_tx, hold_rx) = tokio::sync::mpsc::channel(1);
        let mut guarded = GuardedIo::new(
            server,
            MAX_HEAD_BYTES,
            MAX_HEADERS_USED,
            false,
            false,
            hold_rx,
        );
        client
            .write_all(&case_input)
            .await
            .expect("write head and over-long chunk-size line");
        client
            .shutdown()
            .await
            .expect("close the client write half");
        // Drain until EOF so the canned refusal is fully flushed.
        loop {
            let mut buffer = [0u8; 512];
            let read = guarded.read(&mut buffer).await.expect("guarded read");
            if read == 0 {
                break;
            }
        }
        drop(guarded);
        let mut response = Vec::new();
        client
            .read_to_end(&mut response)
            .await
            .expect("read canned refusal");
        response
    })
    .await;
    let text = String::from_utf8_lossy(&response);
    assert!(
        text.starts_with("HTTP/1.1 400 Bad Request\r\n"),
        "{}",
        case_failure(
            "chunk-size-line-129",
            Some(chunk_start),
            &case_input,
            &format!("over-long chunk-size line must produce a typed 400, got: {text}")
        )
    );
}

/// Empty input and every proper prefix of every accept seed must produce a
/// typed NeedMore or (once the full head is present) an accepted head —
/// never a refusal, and framing must only be reported when complete. Each
/// split case runs inside its own named 2s watchdog; a timeout cannot
/// preempt the CPU-only scanner loop, it can only notice after the loop
/// yields or returns at the `yield_now` inside each case.
#[tokio::test]
async fn empty_and_every_proper_prefix_is_typed_incomplete_or_accepted() {
    let empty: [u8; 0] = [];
    watchdog("empty-input", &empty, async {
        let verdict = contiguous_verdict(&empty);
        assert_eq!(
            verdict,
            Verdict::NeedMore,
            "{}",
            case_failure(
                "empty-input",
                None,
                &empty,
                "empty input must be typed NeedMore, never a refusal"
            )
        );
        tokio::task::yield_now().await;
    })
    .await;
    for (name, model) in seed_pool() {
        let wire = model.encode();
        for split in 0..wire.len() {
            let prefix = &wire[..split];
            let case = format!("{name}-prefix-{split}");
            watchdog(&case, prefix, async {
                // CPU-only scanner batch: the watchdog cannot preempt it.
                let (verdict, framing) = contiguous_framing(prefix);
                assert!(
                    matches!(verdict, Verdict::NeedMore | Verdict::Complete),
                    "{}",
                    case_failure(
                        &case,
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
                        &case,
                        Some(split),
                        &wire,
                        "framing must be reported only when complete"
                    )
                );
                // Feeding the remainder must always complete the accepted seed.
                assert_eq!(
                    split_verdict(prefix, &wire[split..]),
                    Verdict::Complete,
                    "{}",
                    case_failure(
                        &case,
                        Some(split),
                        &wire,
                        "completing the feed must accept the seed"
                    )
                );
                tokio::task::yield_now().await;
            })
            .await;
        }
    }
}
