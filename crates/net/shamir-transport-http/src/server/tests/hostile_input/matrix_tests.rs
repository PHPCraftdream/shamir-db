//! Deterministic mutation matrix for the crate HTTP/1 head scanner
//! (`src/framing/scanner.rs:48` `feed`, `:114` `validate_head`) compared
//! against the real Hyper parser, with an accepted encode/decode control.

use super::support::{
    case_failure, drive_hyper, head_field_count, header_value, parsed_framing, read_content_length,
    rewrite_content_length, ParsedOutcome, RequestModel, Xorshift, CHUNKED_TWO_CHUNK_CONTROL_HEAD,
    FIXED_CONTROL_CANONICAL_BYTES, MAX_HEADERS_USED,
};
use crate::framing::scanner::{Framing, Scanner, Verdict};
use std::time::Duration;

/// Head byte cap used for generic cases (production default, config.rs:54).
pub(super) const MAX_HEAD_BYTES: usize = 8192;
/// Randomized-split rounds per mutation sweep.
pub(super) const RANDOM_SPLIT_ROUNDS: usize = 64;
/// Random mutation rounds aimed at roughly five seconds of runtime.
pub(super) const RANDOM_MUTATION_ROUNDS: usize = 256;
/// How many random-mutation rounds also cross-check Hyper.
pub(super) const HYPER_RANDOM_ROUNDS: usize = 32;
/// Byte values used for every-byte replacement.
pub(super) const HOSTILE_BYTES: [u8; 4] = [0x00, 0xff, 0x7f, 0x80];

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
    // A Transfer-Encoding that is not chunked has no independently decodable
    // body framing (`parsed_framing` reports `Fixed(0)` for it, because it
    // sees no Content-Length); such heads are unclassifiable here, not
    // silently treated as empty-bodied.
    if let Some(encoding) = header_value(wire, b"Transfer-Encoding") {
        let chunked = encoding
            .split(',')
            .any(|token| token.trim().eq_ignore_ascii_case("chunked"));
        if !chunked {
            return None;
        }
    }
    match parsed_framing(wire) {
        Some(Some(Framing::Chunked)) => {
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
        Some(Some(Framing::Fixed(length))) => {
            let start = head_end;
            let end = start.checked_add(length as usize)?;
            Some(ExpectedDecoded {
                method,
                target,
                // Absent Content-Length field means no declared length even
                // when the scanner's empty-body framing is Fixed(0).
                declared_length: read_content_length(wire),
                content_type,
                body: wire.get(start..end)?.to_vec(),
            })
        }
        None | Some(None) => None,
    }
}

/// Asserts a served Hyper head matches the values decoded independently
/// from the actual input bytes. Returns `true` when Hyper served the head
/// but the actual bytes are genuinely unclassifiable (no independently
/// decodable head boundary or framing): such inputs are counted by the
/// caller as unclassified, never converted into an assertion failure.
/// Refused heads are not unclassified (the accept/refuse oracle covers
/// them) and return `false`.
pub(super) fn assert_served_matches_decoded(
    head: &ParsedOutcome,
    actual: Option<ExpectedDecoded>,
    case: &str,
    offset: Option<usize>,
    input: &[u8],
) -> bool {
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
        ParsedOutcome::Refused(_) => return false,
    };
    let Some(expected) = actual else {
        // Genuinely unclassifiable input: the bytes decode to no expected
        // head/framing, so there is nothing to compare. Counted by the
        // caller, never a red-oracle failure.
        return true;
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
    false
}

pub(super) fn replacement_stride(length: usize) -> usize {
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
        // One case-named watchdog per seed. It cannot preempt the CPU-only
        // scanner/split loops below; a timeout is only observed after the
        // case yields or returns (at the `yield_now` at the end of this
        // block). The Hyper await is inside the same named watchdog.
        watchdog(name, &wire, async {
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
            let outcome = drive_hyper(&wire).await;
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
                             fires at await points; it cannot preempt CPU-only loops that \
                             never await)"
                        )
                    )
                ),
            }
            tokio::task::yield_now().await;
        })
        .await;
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
        let case = format!("length-mutation-{index}");
        // Case-named watchdog: it cannot preempt the CPU-only scanner and
        // split loops below; a timeout is only observed after the case
        // yields or returns (at the `yield_now` at the end of this block).
        // The awaited Hyper portion for Complete verdicts runs inside the
        // same named watchdog.
        watchdog(&case, &mutated, async {
            let (seen, framing_seen) = contiguous_framing(&mutated);
            assert_eq!(
                seen,
                verdict,
                "{}",
                case_failure(&case, None, &mutated, "typed verdict mismatch")
            );
            assert_eq!(
                framing_seen,
                framing.map(Framing::Fixed),
                "{}",
                case_failure(&case, None, &mutated, "framing mismatch")
            );
            for split in 0..=mutated.len() {
                assert_eq!(
                    split_verdict(&mutated[..split], &mutated[split..]),
                    verdict,
                    "{}",
                    case_failure(&case, Some(split), &mutated, "split changed the verdict")
                );
            }
            if verdict == Verdict::Complete {
                // The scanner validates heads only; Hyper must refuse the
                // truncated body and never deliver it to the service.
                let outcome = drive_hyper(&mutated).await;
                outcome.ensure_live(&case, &mutated);
                // Refused expected; Served and TimedOut are failures.
                match outcome {
                    ParsedOutcome::Refused(_) => {}
                    ParsedOutcome::Served(_) => panic!(
                        "{}",
                        case_failure(
                            &case,
                            None,
                            &mutated,
                            "Hyper must not complete a body shorter than its declared Content-Length"
                        )
                    ),
                    ParsedOutcome::TimedOut(phase) => panic!(
                        "{}",
                        case_failure(
                            &case,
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
            tokio::task::yield_now().await;
        })
        .await;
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
    // Case-named watchdog per cap case; it cannot preempt the CPU-only
    // scanner calls and only observes expiry after the case yields/returns.
    watchdog("head-too-large", &wire, async {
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
        tokio::task::yield_now().await;
    })
    .await;
    let mut exact = RequestModel::fixed("GET", "/", b"");
    let head_overhead_with_one_char = RequestModel::fixed("GET", "/a", b"").encode().len() - 1;
    exact.target = format!(
        "/{}",
        "a".repeat(MAX_HEAD_BYTES - head_overhead_with_one_char)
    );
    let exact_wire = exact.encode();
    watchdog("head-exact", &exact_wire, async {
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
        tokio::task::yield_now().await;
    })
    .await;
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
        let case = "header-count";
        // The count derives from actual encoder-produced head lines.
        let encoded_fields = head_field_count(&wire);
        watchdog(case, &wire, async {
            assert_eq!(
                encoded_fields,
                count,
                "{}",
                case_failure(
                    case,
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
                case_failure(case, None, &wire, "typed verdict mismatch")
            );
            tokio::task::yield_now().await;
        })
        .await;
    }
    let duplicated = rewrite_two_headers(
        &RequestModel::fixed("POST", "/p", b"z").encode(),
        b"Content-Length: 1\r\nContent-Length: 2\r\n",
        b"Content-Length: 1\r\n",
    );
    watchdog("repeated-length", &duplicated, async {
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
        tokio::task::yield_now().await;
    })
    .await;
    let chunked_conflict = RequestModel::chunked("POST", "/p", &[b"a"], &[]);
    let conflict_wire = chunked_conflict.encode();
    let conflict = replace_header_line(
        &conflict_wire,
        b"Transfer-Encoding: chunked\r\n",
        b"Content-Length: 1\r\nTransfer-Encoding: chunked\r\n",
    );
    watchdog("length-plus-chunked", &conflict, async {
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
        tokio::task::yield_now().await;
    })
    .await;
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
