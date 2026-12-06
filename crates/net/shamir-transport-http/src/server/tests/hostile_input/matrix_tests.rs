//! Deterministic mutation matrix for the crate HTTP/1 head scanner
//! (`src/framing/scanner.rs:48` `feed`, `:114` `validate_head`) compared
//! against the real Hyper parser, with an accepted encode/decode control.

use super::support::{
    case_failure, drive_hyper, drive_hyper_split, first_chunk_size_line_span, head_field_count,
    header_value, parsed_framing, read_content_length, rewrite_content_length, ArmGuard,
    ParsedOutcome, RequestModel, Xorshift, CHUNKED_TWO_CHUNK_CONTROL_HEAD,
    FIXED_CONTROL_CANONICAL_BYTES, MAX_HEADERS_USED,
};
use crate::framing::guarded_io::GuardedIo;
use crate::framing::scanner::{Framing, Scanner, Verdict};
use std::time::Duration;
use tokio::io::{duplex, AsyncReadExt, AsyncWriteExt};

/// Head byte cap used for generic cases (production default, config.rs:54).
const MAX_HEAD_BYTES: usize = 8192;
/// Randomized-split rounds per mutation sweep.
const RANDOM_SPLIT_ROUNDS: usize = 64;
/// Random mutation rounds aimed at roughly five seconds of runtime.
const RANDOM_MUTATION_ROUNDS: usize = 256;
/// How many random-mutation rounds also cross-check Hyper.
const HYPER_RANDOM_ROUNDS: usize = 32;
/// Byte values used for every-byte replacement.
const HOSTILE_BYTES: [u8; 4] = [0x00, 0xff, 0x7f, 0x80];

pub(super) fn seed_pool() -> Vec<(&'static str, RequestModel)> {
    let mut eight_headers = RequestModel::fixed("POST", "/shamir/v1/ping", b"payload");
    eight_headers.headers.reserve(7);
    for index in 0..7 {
        eight_headers
            .headers
            .push((format!("X-Slot-{index}"), format!("value-{index}")));
    }
    vec![
        (
            "fixed-control",
            RequestModel::fixed("POST", "/shamir/v1/ping", b"hello"),
        ),
        (
            "chunked-two-chunk",
            RequestModel::chunked(
                "POST",
                "/shamir/v1/ping",
                &[b"ab", b"cde"],
                &[(String::from("X-Trailer"), String::from("v"))],
            ),
        ),
        (
            "long-target",
            RequestModel::fixed("GET", &format!("/{}", "a".repeat(520)), b""),
        ),
        ("eight-headers", eight_headers),
        ("empty-get", RequestModel::fixed("GET", "/", b"")),
    ]
}

pub(super) fn contiguous_verdict(input: &[u8]) -> Verdict {
    let mut scanner = Scanner::new();
    scanner.feed(input, MAX_HEAD_BYTES, MAX_HEADERS_USED)
}

pub(super) fn contiguous_framing(input: &[u8]) -> (Verdict, Option<Framing>) {
    let mut scanner = Scanner::new();
    let verdict = scanner.feed(input, MAX_HEAD_BYTES, MAX_HEADERS_USED);
    (verdict, scanner.framing())
}

pub(super) fn split_verdict(prefix: &[u8], rest: &[u8]) -> Verdict {
    let mut scanner = Scanner::new();
    let first = scanner.feed(prefix, MAX_HEAD_BYTES, MAX_HEADERS_USED);
    if first == Verdict::NeedMore {
        scanner.feed(rest, MAX_HEAD_BYTES, MAX_HEADERS_USED)
    } else {
        first
    }
}

fn expected_framing(model: &RequestModel) -> Framing {
    match model.declared_length() {
        Some(length) => Framing::Fixed(length),
        None => Framing::Chunked,
    }
}

/// Expected decoded request, parsed from the actual encoded bytes without
/// consulting the scanner or Hyper; never a raw byte literal.
#[derive(Clone)]
pub(super) struct ExpectedDecoded {
    method: String,
    target: String,
    declared_length: Option<u64>,
    content_type: Option<String>,
    body: Vec<u8>,
}

/// Byte index just past the head terminator: strict CRLFCRLF, falling
/// back to a bare LF-LF boundary so the documented discrepancy decodes.
fn head_terminator_end(wire: &[u8]) -> Option<usize> {
    if let Some(position) = wire.windows(4).position(|window| window == b"\r\n\r\n") {
        return Some(position + 4);
    }
    for position in 0..wire.len().saturating_sub(1) {
        if &wire[position..position + 2] == b"\n\n" {
            return Some(position + 2);
        }
    }
    None
}

/// Byte span of one CRLF-or-bare-LF line: (line_end, next_line_start).
fn lf_line_span(wire: &[u8], cursor: usize) -> Option<(usize, usize)> {
    let newline = cursor + wire.get(cursor..)?.iter().position(|byte| *byte == b'\n')?;
    let line_end = if newline > cursor && wire[newline - 1] == b'\r' {
        newline - 1
    } else {
        newline
    };
    Some((line_end, newline + 1))
}

/// Independently decodes the request from the actual wire bytes; `None`
/// when line, head boundary or framing cannot be decoded from the bytes.
pub(super) fn expected_decoded(wire: &[u8]) -> Option<ExpectedDecoded> {
    let (line_end, _) = lf_line_span(wire, 0)?;
    let line = std::str::from_utf8(&wire[..line_end]).ok()?;
    let mut tokens = line.split(' ');
    let method = tokens.next()?.to_owned();
    let target = tokens.next()?.to_owned();
    let head_end = head_terminator_end(wire)?;
    // Only visible-ASCII header values are decodable on both sides (the
    // HTTP header-value grammar and `HeaderValue::to_str` agree), so a
    // hostile byte in a value decodes to `None` on both sides.
    let content_type = header_value(wire, b"Content-Type").filter(|value| {
        value
            .bytes()
            .all(|byte| (0x20..0x7f).contains(&byte) || byte == b'\t')
    });
    match parsed_framing(wire) {
        Some(Framing::Chunked) => {
            let mut cursor = head_end;
            let mut body = Vec::new();
            loop {
                let (line_end, next) = lf_line_span(wire, cursor)?;
                let size_text = std::str::from_utf8(&wire[cursor..line_end]).ok()?;
                let size = usize::from_str_radix(size_text, 16).ok()?;
                cursor = next;
                let chunk = wire.get(cursor..cursor + size)?.to_vec();
                body.extend_from_slice(&chunk);
                cursor += size;
                let (_, next) = lf_line_span(wire, cursor)?;
                cursor = next;
                if size == 0 {
                    break;
                }
            }
            Some(ExpectedDecoded {
                method,
                target,
                declared_length: None,
                content_type,
                body,
            })
        }
        Some(Framing::Fixed(length)) => {
            let start = head_end;
            let end = start.checked_add(length as usize)?;
            Some(ExpectedDecoded {
                method,
                target,
                declared_length: Some(length),
                content_type,
                body: wire.get(start..end)?.to_vec(),
            })
        }
        None => None,
    }
}

/// Asserts a served Hyper head matches the values decoded independently
/// from the actual input bytes; a served undecodable head is a mismatch.
pub(super) fn assert_served_matches_decoded(
    head: &ParsedOutcome,
    actual: Option<ExpectedDecoded>,
    case: &str,
    offset: Option<usize>,
    input: &[u8],
) {
    // ensure_live is not a compiler-recognized exhaustiveness guarantee, so
    // every outcome must be matched explicitly: a served head continues to
    // the decoded-value comparison, a harness timeout is an unconditional
    // failure, and an expected-refusal case simply returns (the subsequent
    // accept/refuse oracle catches any unexpected status).
    let head = match head {
        ParsedOutcome::Served(head) => head,
        ParsedOutcome::TimedOut(phase) => panic!(
            "{}",
            case_failure(
                case,
                offset,
                input,
                &format!(
                    "harness timeout/failure in phase {phase} (the 2s watchdog only \
                     fires at await points; it cannot preempt CPU-only loops that never await)"
                )
            )
        ),
        ParsedOutcome::Refused(_) => return,
    };
    let Some(expected) = actual else {
        // No strict CRLFCRLF head boundary in the actual bytes means the
        // documented bare-LF discrepancy applies; anything else served
        // without a decodable head is a red-oracle mismatch.
        if input
            .windows(4)
            .position(|window| window == b"\r\n\r\n")
            .is_none()
        {
            return;
        }
        panic!(
            "{}",
            case_failure(
                case,
                offset,
                input,
                "Hyper served a request whose actual bytes decode to no expected framing"
            )
        );
    };
    assert_eq!(
        head.method,
        expected.method,
        "{}",
        case_failure(case, offset, input, "Hyper method mismatch")
    );
    assert_eq!(
        head.target,
        expected.target,
        "{}",
        case_failure(case, offset, input, "Hyper target mismatch")
    );
    assert_eq!(
        head.content_length,
        expected.declared_length,
        "{}",
        case_failure(
            case,
            offset,
            input,
            "Hyper declared Content-Length mismatch"
        )
    );
    assert_eq!(
        head.content_type.as_deref(),
        expected.content_type.as_deref(),
        "{}",
        case_failure(case, offset, input, "Hyper Content-Type mismatch")
    );
    assert_eq!(
        head.body,
        expected.body,
        "{}",
        case_failure(case, offset, input, "Hyper body mismatch")
    );
}

fn replacement_stride(length: usize) -> usize {
    if length > 512 {
        (length / 128).max(1)
    } else {
        1
    }
}

/// Two-second watchdog; cannot preempt CPU loops that never await, so it
/// only fires at await points inside the bounded harness futures.
pub(super) async fn watchdog<Output>(
    case: &str,
    input: &[u8],
    future: impl std::future::Future<Output = Output>,
) -> Output {
    tokio::time::timeout(Duration::from_secs(2), future)
        .await
        .unwrap_or_else(|_| panic!("{}", case_failure(case, None, input, "2s watchdog elapsed")))
}

#[tokio::test]
async fn accepted_seed_control_matches_model_hyper_and_canonical_bytes() {
    for (name, model) in seed_pool() {
        let wire = model.encode();
        assert_eq!(
            model.encode(),
            wire,
            "{}",
            case_failure(name, None, &wire, "encoder must be deterministic")
        );
        let (verdict, framing) = contiguous_framing(&wire);
        assert_eq!(
            verdict,
            Verdict::Complete,
            "{}",
            case_failure(name, None, &wire, "control seed must be accepted")
        );
        assert_eq!(
            framing,
            Some(expected_framing(&model)),
            "{}",
            case_failure(name, None, &wire, "control framing must match the model")
        );
        for split in 0..=wire.len() {
            assert_eq!(
                split_verdict(&wire[..split], &wire[split..]),
                Verdict::Complete,
                "{}",
                case_failure(name, Some(split), &wire, "split changed the verdict")
            );
        }
        let mut randomizer = Xorshift::new(0x2145_0001);
        for _ in 0..RANDOM_SPLIT_ROUNDS {
            let first = randomizer.below(wire.len() + 1);
            let second = first + randomizer.below(wire.len() + 1 - first);
            assert_eq!(
                split_verdict(&wire[..first], &wire[first..]),
                Verdict::Complete,
                "{}",
                case_failure(
                    name,
                    Some(first),
                    &wire,
                    "randomized split changed the verdict"
                )
            );
            let mut scanner = Scanner::new();
            scanner.feed(&wire[..first], MAX_HEAD_BYTES, MAX_HEADERS_USED);
            scanner.feed(&wire[first..second], MAX_HEAD_BYTES, MAX_HEADERS_USED);
            assert_eq!(
                scanner.feed(&wire[second..], MAX_HEAD_BYTES, MAX_HEADERS_USED),
                Verdict::Complete,
                "{}",
                case_failure(
                    name,
                    Some(second),
                    &wire,
                    "two-way random split changed the verdict"
                )
            );
        }
        let outcome = watchdog(name, &wire, drive_hyper(&wire)).await;
        outcome.ensure_live(name, &wire);
        match outcome {
            ParsedOutcome::Served(head) => {
                assert_eq!(
                    head.method,
                    model.method,
                    "{}",
                    case_failure(name, None, &wire, "Hyper method mismatch")
                );
                assert_eq!(
                    head.target,
                    model.target,
                    "{}",
                    case_failure(name, None, &wire, "Hyper target mismatch")
                );
                assert_eq!(
                    head.content_length,
                    model.declared_length(),
                    "{}",
                    case_failure(name, None, &wire, "Hyper Content-Length mismatch")
                );
                assert_eq!(
                    head.content_type.as_deref(),
                    Some("application/msgpack"),
                    "{}",
                    case_failure(name, None, &wire, "Hyper Content-Type mismatch")
                );
                assert_eq!(
                    head.body,
                    model.expected_body(),
                    "{}",
                    case_failure(name, None, &wire, "Hyper body mismatch")
                );
            }
            ParsedOutcome::Refused(status) => {
                panic!(
                    "{}",
                    case_failure(
                        name,
                        None,
                        &wire,
                        &format!("Hyper refused the control: {status}")
                    )
                );
            }
            ParsedOutcome::TimedOut(phase) => panic!(
                "{}",
                case_failure(
                    name,
                    None,
                    &wire,
                    &format!(
                        "harness timeout/failure in phase {phase} (the 2s watchdog only \
                         fires at await points; it cannot preempt CPU-only loops that never await)"
                    )
                )
            ),
        }
    }
}

#[tokio::test]
async fn fixed_and_chunked_controls_assert_canonical_bytes() {
    let fixed = RequestModel::fixed("POST", "/shamir/v1/ping", b"hello");
    assert_eq!(
        fixed.encode().as_slice(),
        FIXED_CONTROL_CANONICAL_BYTES,
        "fixed control must encode to the canonical byte sequence"
    );
    let chunked = RequestModel::chunked(
        "POST",
        "/shamir/v1/ping",
        &[b"ab", b"cde"],
        &[(String::from("X-Trailer"), String::from("v"))],
    );
    let expected =
        format!("{CHUNKED_TWO_CHUNK_CONTROL_HEAD}2\r\nab\r\n3\r\ncde\r\n0\r\nX-Trailer: v\r\n\r\n");
    assert_eq!(
        chunked.encode(),
        expected.into_bytes(),
        "chunked control must encode to the canonical byte sequence"
    );
}

#[tokio::test]
async fn every_byte_replacement_yields_typed_split_stable_verdicts() {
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
                        name,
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
                            name,
                            Some(offset),
                            &mutated,
                            &format!(
                                "split {split} changed the verdict for byte {replacement:#04x}"
                            )
                        )
                    );
                }
                // Framing oracle: a complete scan must carry the framing
                // independently parsed from the head, never a bare bool.
                if expected == Verdict::Complete {
                    assert_eq!(
                        framing_seen,
                        parsed_framing(&mutated),
                        "{}",
                        case_failure(
                            name,
                            Some(offset),
                            &mutated,
                            "complete scan framing must match the independently parsed framing"
                        )
                    );
                }
                // Hyper cross-check on head-region replacements, every
                // fourth stride position. Accept/refuse agreement holds for
                // every case including high-bit bytes; the only documented
                // discrepancy is the scanner's CRLF requirement versus
                // Hyper's bare-LF acceptance, so CR/LF replacements assert
                // only the typed scanner outcome.
                if offset < head_end && (offset / stride).is_multiple_of(4) {
                    let original = wire[offset];
                    let crlf_replacement = original == b'\r' || original == b'\n';
                    let outcome = watchdog(name, &mutated, drive_hyper(&mutated)).await;
                    outcome.ensure_live(name, &mutated);
                    if !crlf_replacement {
                        // Decoded-value oracle: any served head must match
                        // the actual input; only crlf_replacement is exempt.
                        assert_served_matches_decoded(
                            &outcome,
                            expected_decoded(&mutated),
                            name,
                            Some(offset),
                            &mutated,
                        );
                        assert_eq!(
                            matches!(outcome, ParsedOutcome::Served(_)),
                            expected == Verdict::Complete,
                            "{}",
                            case_failure(
                                name,
                                Some(offset),
                                &mutated,
                                &format!(
                                    "Hyper and scanner disagree for byte {replacement:#04x} \
                                     (suspected production defect if this fails)"
                                )
                            )
                        );
                    }
                }
            }
        }
    }
}

#[tokio::test]
async fn declared_length_mutations_rewritten_from_the_actual_header_are_typed() {
    let model = RequestModel::fixed("POST", "/shamir/v1/ping", b"hello");
    let wire = model.encode();
    let actual = read_content_length(&wire).expect("control carries Content-Length");
    assert_eq!(actual, 5, "control declares the real body length");
    let cases: [(String, Verdict, Option<u64>); 4] = [
        (
            (actual + 1).to_string(),
            Verdict::Complete,
            Some(actual + 1),
        ),
        (
            String::from("4294967295"),
            Verdict::Complete,
            Some(4_294_967_295),
        ),
        (
            String::from("18446744073709551615"),
            Verdict::Complete,
            Some(u64::MAX),
        ),
        (String::from(""), Verdict::BadRequest, None),
    ];
    for (index, (value, verdict, framing)) in cases.into_iter().enumerate() {
        let mutated = rewrite_content_length(&wire, &value);
        let (seen, framing_seen) = contiguous_framing(&mutated);
        assert_eq!(
            seen,
            verdict,
            "{}",
            case_failure(
                &format!("length-mutation-{index}"),
                None,
                &mutated,
                "typed verdict mismatch"
            )
        );
        assert_eq!(
            framing_seen,
            framing.map(Framing::Fixed),
            "{}",
            case_failure(
                &format!("length-mutation-{index}"),
                None,
                &mutated,
                "framing mismatch"
            )
        );
        for split in 0..=mutated.len() {
            assert_eq!(
                split_verdict(&mutated[..split], &mutated[split..]),
                verdict,
                "{}",
                case_failure(
                    &format!("length-mutation-{index}"),
                    Some(split),
                    &mutated,
                    "split changed the verdict"
                )
            );
        }
        if verdict == Verdict::Complete {
            // The scanner validates heads only; Hyper must refuse the
            // truncated body and never deliver it to the service.
            let outcome = watchdog("length-mutation", &mutated, drive_hyper(&mutated)).await;
            outcome.ensure_live("length-mutation", &mutated);
            // Refused expected; Served and TimedOut are failures.
            match outcome {
                ParsedOutcome::Refused(_) => {}
                ParsedOutcome::Served(_) => panic!(
                    "{}",
                    case_failure(
                        "length-mutation",
                        None,
                        &mutated,
                        "Hyper must not complete a body shorter than its declared Content-Length"
                    )
                ),
                ParsedOutcome::TimedOut(phase) => panic!(
                    "{}",
                    case_failure(
                        "length-mutation",
                        None,
                        &mutated,
                        &format!(
                            "harness timeout/failure in phase {phase} (the 2s watchdog only \
                             fires at await points; it cannot preempt CPU-only loops that \
                             never await)"
                        )
                    )
                ),
            }
        }
    }
    // Positive control: +1 rewrite plus one extra body byte is served.
    let satisfied = rewrite_content_length(&wire, &(actual + 1).to_string());
    let mut satisfied = satisfied;
    satisfied.push(b'!');
    let outcome = watchdog("length-satisfied", &satisfied, drive_hyper(&satisfied)).await;
    outcome.ensure_live("length-satisfied", &satisfied);
    match outcome {
        ParsedOutcome::Served(head) => {
            assert_eq!(
                head.content_length,
                Some(actual + 1),
                "{}",
                case_failure(
                    "length-satisfied",
                    None,
                    &satisfied,
                    "Hyper Content-Length mismatch"
                )
            );
            let mut expected_body = model.expected_body();
            expected_body.push(b'!');
            assert_eq!(
                head.body,
                expected_body,
                "{}",
                case_failure("length-satisfied", None, &satisfied, "Hyper body mismatch")
            );
        }
        ParsedOutcome::Refused(status) => panic!(
            "{}",
            case_failure(
                "length-satisfied",
                None,
                &satisfied,
                &format!("Hyper refused a fully-satisfied rewrite: {status}")
            )
        ),
        ParsedOutcome::TimedOut(phase) => panic!(
            "{}",
            case_failure(
                "length-satisfied",
                None,
                &satisfied,
                &format!(
                    "harness timeout/failure in phase {phase} (the 2s watchdog only \
                     fires at await points; it cannot preempt CPU-only loops that never await)"
                )
            )
        ),
    }
}

#[tokio::test]
async fn head_size_header_count_and_repetition_caps_are_typed() {
    let mut too_long = RequestModel::fixed("GET", "/", b"");
    too_long.target = format!("/{}", "a".repeat(MAX_HEAD_BYTES));
    let wire = too_long.encode();
    assert_eq!(
        contiguous_verdict(&wire),
        Verdict::TooLarge,
        "{}",
        case_failure(
            "head-too-large",
            None,
            &wire,
            "head over the byte budget must be TooLarge"
        )
    );
    let mut exact = RequestModel::fixed("GET", "/", b"");
    let head_overhead_with_one_char = RequestModel::fixed("GET", "/a", b"").encode().len() - 1;
    exact.target = format!(
        "/{}",
        "a".repeat(MAX_HEAD_BYTES - head_overhead_with_one_char)
    );
    let exact_wire = exact.encode();
    assert_eq!(
        exact_wire.len(),
        MAX_HEAD_BYTES,
        "{}",
        case_failure(
            "head-exact",
            None,
            &exact_wire,
            "fixture must be exactly the cap"
        )
    );
    assert_eq!(
        contiguous_verdict(&exact_wire),
        Verdict::Complete,
        "{}",
        case_failure(
            "head-exact",
            None,
            &exact_wire,
            "head exactly at the cap must be accepted"
        )
    );
    let base_fields =
        head_field_count(&RequestModel::fixed("POST", "/shamir/v1/ping", b"x").encode());
    for count in [MAX_HEADERS_USED, MAX_HEADERS_USED + 1] {
        let mut model = RequestModel::fixed("POST", "/shamir/v1/ping", b"x");
        for index in 0..count - base_fields {
            model
                .headers
                .push((format!("X-Field-{index}"), String::from("v")));
        }
        let wire = model.encode();
        // The count derives from actual encoder-produced head lines.
        let encoded_fields = head_field_count(&wire);
        assert_eq!(
            encoded_fields,
            count,
            "{}",
            case_failure(
                "header-count",
                None,
                &wire,
                "encoded head field count must match the case"
            )
        );
        let expected = if count > MAX_HEADERS_USED {
            Verdict::TooManyHeaders
        } else {
            Verdict::Complete
        };
        assert_eq!(
            contiguous_verdict(&wire),
            expected,
            "{}",
            case_failure("header-count", None, &wire, "typed verdict mismatch")
        );
    }
    let duplicated = rewrite_two_headers(
        &RequestModel::fixed("POST", "/p", b"z").encode(),
        b"Content-Length: 1\r\nContent-Length: 2\r\n",
        b"Content-Length: 1\r\n",
    );
    assert_eq!(
        contiguous_verdict(&duplicated),
        Verdict::BadRequest,
        "{}",
        case_failure(
            "repeated-length",
            None,
            &duplicated,
            "duplicate Content-Length must be BadRequest"
        )
    );
    let chunked_conflict = RequestModel::chunked("POST", "/p", &[b"a"], &[]);
    let conflict_wire = chunked_conflict.encode();
    let conflict = replace_header_line(
        &conflict_wire,
        b"Transfer-Encoding: chunked\r\n",
        b"Content-Length: 1\r\nTransfer-Encoding: chunked\r\n",
    );
    assert_eq!(
        contiguous_verdict(&conflict),
        Verdict::BadRequest,
        "{}",
        case_failure(
            "length-plus-chunked",
            None,
            &conflict,
            "Content-Length with chunked must be BadRequest"
        )
    );
}

/// Scanner must hit the byte cap before the head buffer grows past it;
/// the armed counting allocator measures only this thread (scanner.rs:54).
#[tokio::test]
async fn over_cap_head_allocation_stays_bounded_by_the_cap() {
    const CAP: usize = 8192;
    let mut head = Vec::with_capacity(CAP + 1);
    head.extend_from_slice(b"GET /");
    while head.len() < CAP + 64 {
        head.push(b'a');
    }
    let guard = ArmGuard::arm();
    let mut scanner = Scanner::new();
    let verdict = scanner.feed(&head, CAP, MAX_HEADERS_USED);
    let allocated = super::support::allocated_bytes_during();
    drop(guard);
    assert_eq!(verdict, Verdict::TooLarge, "over-cap head must be TooLarge");
    assert!(
        allocated <= CAP + 128,
        "scanner allocated {allocated} bytes for an over-cap {CAP}-byte head"
    );
}

#[tokio::test]
async fn deterministic_random_mutations_agree_across_splits_and_hyper() {
    let pool: Vec<Vec<u8>> = seed_pool()
        .iter()
        .map(|(_, model)| model.encode())
        .collect();
    let mut randomizer = Xorshift::new(0x2145_2145);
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
        let expected = contiguous_verdict(&input);
        let split = randomizer.below(input.len() + 1);
        assert_eq!(
            split_verdict(&input[..split], &input[split..]),
            expected,
            "{}",
            case_failure(
                &format!("random-{round}"),
                Some(split),
                &input,
                "split changed the verdict"
            )
        );
        if round < HYPER_RANDOM_ROUNDS {
            let contiguous =
                watchdog(&format!("random-{round}"), &input, drive_hyper(&input)).await;
            contiguous.ensure_live(&format!("random-{round}"), &input);
            let split_outcome = watchdog(
                &format!("random-{round}"),
                &input,
                drive_hyper_split(&input, split),
            )
            .await;
            split_outcome.ensure_live(&format!("random-{round}"), &input);
            // Decoded-value oracle for both feeds: any served head must
            // match the values decoded from the actual mutated bytes.
            let decoded = expected_decoded(&input);
            assert_served_matches_decoded(
                &contiguous,
                decoded.clone(),
                &format!("random-{round}"),
                Some(split),
                &input,
            );
            assert_served_matches_decoded(
                &split_outcome,
                decoded,
                &format!("random-{round}"),
                Some(split),
                &input,
            );
            assert_eq!(
                matches!(contiguous, ParsedOutcome::Served(_)),
                matches!(split_outcome, ParsedOutcome::Served(_)),
                "{}",
                case_failure(
                    &format!("random-{round}"),
                    Some(split),
                    &input,
                    "Hyper split classification changed"
                )
            );
        }
    }
}

/// A chunk-size line longer than 128 bytes must be rejected with a typed
/// canned 400 by the guarded reader pipeline itself (guarded_io.rs:373).
/// Head and replaced line are parsed from `RequestModel::chunked` encoder
/// output and the line is replaced with 129 bytes; nothing is hand-typed.
#[tokio::test]
async fn guarded_io_rejects_over_long_chunk_size_line_with_a_typed_400() {
    let model = RequestModel::chunked("POST", "/shamir/v1/request", &[b"x"], &[]);
    let wire = model.encode();
    let (chunk_start, chunk_end) = first_chunk_size_line_span(&wire);
    let mut case_input = wire[..chunk_start].to_vec();
    case_input.extend_from_slice(&[b'f'; 129]);
    let watchdog_input = case_input.clone();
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
    let reader = tokio::spawn(async move {
        // Drain until EOF so the canned refusal is fully flushed.
        let mut drained = 0usize;
        loop {
            let mut buffer = [0u8; 512];
            let read = guarded.read(&mut buffer).await.expect("guarded read");
            drained += read;
            if read == 0 {
                break;
            }
        }
        (guarded, drained)
    });
    let response = watchdog("chunk-size-line-129", &watchdog_input, async {
        client
            .write_all(&wire[..chunk_start])
            .await
            .expect("write chunked head");
        // 129 bytes with no CRLF: one byte past the chunk-size line cap.
        client
            .write_all(&[b'f'; 129])
            .await
            .expect("write over-long chunk-size line");
        let mut response = Vec::new();
        client
            .read_to_end(&mut response)
            .await
            .expect("read canned refusal");
        response
    })
    .await;
    let (guarded, _drained) = reader.await.expect("reader task");
    drop(guarded);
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

/// Replaces the derived Content-Length line with a two-length conflict and
/// keeps the rest of the canonical bytes intact.
fn rewrite_two_headers(wire: &[u8], replacement: &[u8], original: &[u8]) -> Vec<u8> {
    let position = wire
        .windows(original.len())
        .position(|window| window == original)
        .expect("original line must exist");
    let mut out = Vec::with_capacity(wire.len() + replacement.len());
    out.extend_from_slice(&wire[..position]);
    out.extend_from_slice(replacement);
    out.extend_from_slice(&wire[position + original.len()..]);
    out
}

/// Replaces the derived Transfer-Encoding line with a conflicting pair.
fn replace_header_line(wire: &[u8], original: &[u8], replacement: &[u8]) -> Vec<u8> {
    rewrite_two_headers(wire, replacement, original)
}
