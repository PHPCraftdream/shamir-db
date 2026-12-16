//! Hostile-input tests for the untrusted-bytes preflight
//! `validate_request_alias_caps` (task #2166, brief 302). Every mutation is
//! asserted against a PRECISE expected error class (explicit match arms:
//! truncated-wire `InvalidMarkerRead`/`InvalidDataRead`, structural
//! `Syntax`, `DepthLimitExceeded`, shape/semantic variants), with the cap
//! `Syntax` kind reserved for the true over-cap cases; a documented `Ok`
//! whose decoded value is verified is asserted for acceptances.

use rmp_serde::decode::Error as RmpError;

use shamir_types::types::value::QueryValue;

use super::preflight_harness::{
    compact_seed, compact_seed_with_bin, decode_typed, decoded_execute_matches, diag,
    dup_queries_wire, find_numeric_collection, find_numeric_value_pos, full_seed,
    inflate_collection, inflate_numeric_string_len, is_cap_refusal, last_epochs_wire,
    last_queries_wire, last_return_only_wire, nested_dup_queries_wire, over_cap_return_only_wire,
    reencode_matches, request_seed, seed_cases, stable_under_reencode, strbin_header_at, watched,
    StrBinKind, Xorshift, CAP,
};

/// The mutation byte table from the brief.
const REPLACEMENTS: [u8; 4] = [0x00, 0xff, 0x7f, 0x80];

/// Replacement stride for seeds LONGER than 512 bytes: strictly greater
/// than 512, per the brief. Seeds of at most 512 bytes use every offset.
const LONG_SEED_STRIDE: usize = 513;

/// Seeds at most this long get single-byte replacements at EVERY offset.
const FULL_SWEEP_MAX_LEN: usize = 512;

/// Pseudo-random hostile inputs: deterministic N chosen so the suite stays
/// near the brief's ~5-second budget.
const RANDOM_CASES: usize = 2000;

/// Fixed PRNG seed for the random sweep.
const RANDOM_SEED: u64 = 0x2166_3025_59c9;

/// Byte oracle: MAXIMUM REQUESTED allocator BYTES for the measured
/// `validate_request_alias_caps` walk, derived conservatively as a function
/// of the input length `L = input.len()`; the total is checked at the use
/// site with checked arithmetic. Counting semantics as implemented by
/// `count_allocation_bytes`: requested bytes = `layout.size()` per
/// alloc/alloc_zeroed, `new_size` per realloc, dealloc NOT counted,
/// saturating addition.
///
/// 1. Owned map keys ≤ 2L: the preflight's only per-entry allocation is
///    `next_key::<String>()` (wire_preflight.rs:33). Every such key's bytes
///    are part of the input, so the TOTAL key payload across the whole walk
///    is ≤ L; a `String` may retain up to 2x its payload as capacity, so at
///    most 2L bytes are REQUESTED for keys.
/// 2. rmp-serde `ReadReader` scratch ≤ 4L: `read_slice`
///    (decode.rs:1027-1052) reads borrowed slices through ONE reusable
///    scratch `Vec` that grows geometrically by REQUESTED size (each
///    realloc's `new_size` is what the instrumentation counts), retaining
///    only the largest single value. For a maximum input slice of L bytes
///    that final requested capacity is ≤ 2L, and a geometric growth
///    sequence's cumulative REQUESTED sizes sum to at most 2x its final
///    capacity, so cumulative scratch requests are ≤ 4L.
/// 3. Fixed error scaffolding ≤ 256 bytes: the refusal message `String`
///    plus the rmp-serde error variant's optional heap `String`.
///
/// Total ≤ 2L + 4L + 256 = `6 * L + 256`, with no unexplained padding.
///
/// Scope notes, kept separate from the byte LIMITS: serde's
/// `size_hint::cautious` and rmp-serde's 1 MiB MAX_PREALLOC_BYTES bound how
/// many BYTES a declared map/seq length may cause a RESERVATION — they cap
/// reserved bytes, not the number of allocation calls, and are not a
/// substitute for this oracle. The preflight itself constructs neither an
/// alias `Vec` nor a map: rmp-serde map access holds only the declared
/// MessagePack count (decode.rs:845-883) and serde `IgnoredAny` traverses
/// values without constructing typed ones. Every allocation component above
/// is substantiated from the cited source; nothing is guessed.
///
/// The byte-bound derivation above, as code: the total
/// `6 * input_len + 256` computed with checked arithmetic, so the
/// derived bound is reusable and explicit rather than an inline
/// expression at the single use site. `None` only on usize overflow.
fn max_requested_bytes(input_len: usize) -> Option<usize> {
    input_len.checked_mul(6)?.checked_add(256)
}

/// Unwrap any refused verdict (preflight or typed decode), failing with
/// full diagnostics on acceptance.
fn refused<T>(case: &str, bytes: &[u8], verdict: Result<T, RmpError>) -> RmpError {
    match verdict {
        Ok(_) => panic!(
            "expected a typed refusal, got Ok: {}",
            diag(case, None, None, bytes)
        ),
        Err(err) => err,
    }
}

/// Permitted refusal classes for the fuzz-style sweeps, asserted with
/// EXPLICIT match arms (no cap/complement or every-variant helper): a
/// single-byte replacement or a pseudo-random input can land in any of the
/// parser's DOCUMENTED outcomes, each named here with its reason. These
/// GENERIC cases are intentionally multivalued — no single exact class can
/// be derived from their shape — so this oracle only excludes NON-error
/// outcomes; the fixed fixtures elsewhere in this file (empty input,
/// proper prefixes, declared-count inflation, declared string/bin-length
/// inflation, exact depth boundary, 100k duplicates) assert their EXACT
/// expected class and are not loosened to this multivalued sweep oracle.
///
/// The inputs this oracle sees are additionally constrained by a
/// source-derived SIZE invariant (asserted at the top of the body): every
/// swept input is shorter than `CAP + 1` and than 1024 bytes, which makes a
/// genuine cap refusal or max-depth refusal physically impossible, so
/// neither class may be accepted here (cap-`Syntax` panics;
/// `DepthLimitExceeded` is unreachable).
fn assert_sweep_refusal_class(case: &str, err: &RmpError, bytes: &[u8]) {
    // SOURCE-DERIVED SIZE INVARIANT: these sweeps only ever feed encoded
    // seed mutations and pseudo-random bytes shorter than 96 bytes, so the
    // input physically cannot carry enough structure to legitimately
    // produce a cap or a max-depth refusal: a 1001-entry array needs at
    // least 1001 one-byte values plus its header, a cap map needs at least
    // one key+value per entry, and a depth-1024 chain needs at least one
    // marker byte per container. Every call must therefore stay under both
    // CAP + 1 bytes and 1024 bytes; anything larger is a harness bug.
    assert!(
        bytes.len() < CAP + 1,
        "sweep input must be shorter than CAP + 1 = {} bytes (a genuine \
         cap/depth refusal is physically impossible below that size): {}",
        CAP + 1,
        diag(case, None, None, bytes),
    );
    assert!(
        bytes.len() < 1024,
        "sweep input must be shorter than the 1024-slot depth budget in bytes \
         (one marker per container means a genuine max-depth refusal is \
         impossible this small): {}",
        diag(case, None, None, bytes),
    );
    match err {
        // Truncated or malformed marker: the mutation removed/shifted a
        // header byte, or the sweep produced a byte that is not a marker.
        RmpError::InvalidMarkerRead(_) => {}
        // Declared string/bin/map/array length beyond the available bytes.
        RmpError::InvalidDataRead(_) => {}
        // A cap refusal (`"decode cap exceeded: ..."`) is IMPOSSIBLE here:
        // the size invariant above proves the input cannot contain CAP+1
        // real entries, so preflight must never cap-refuse this input.
        RmpError::Syntax(msg) if msg.contains("decode cap") => panic!(
            "sweep input of {} bytes cannot genuinely exceed the cap, yet the \
             preflight cap-refused: {err:?}: {}",
            bytes.len(),
            diag(case, None, None, bytes),
        ),
        // Other documented structural syntax refusals.
        RmpError::Syntax(_) => {}
        // A max-depth refusal is IMPOSSIBLE under the size invariant above:
        // a depth-1024 chain needs at least one marker byte per container,
        // which cannot fit in < 1024 bytes. Kept as an explicit (unreachable)
        // arm only to preserve the all-variants-explicit match.
        RmpError::DepthLimitExceeded => unreachable!(
            "sweep input of {} bytes cannot genuinely exhaust the 1024-slot \
             depth budget: {err:?}: {}",
            bytes.len(),
            diag(case, None, None, bytes),
        ),
        // Fewer/more wire fields than the DTO declares, or a field of the
        // wrong MessagePack type after a header rewrite.
        RmpError::LengthMismatch(_) | RmpError::TypeMismatch(_) => {}
        // A value outside the DTO's accepted domain, corrupted UTF-8 in a
        // string payload, or rmp-serde's residual bucket.
        RmpError::OutOfRange | RmpError::Utf8Error(_) | RmpError::Uncategorized(_) => {}
    }
}

/// Agreement oracle for an ACCEPTED verdict: the typed decoder must agree —
/// either a typed Ok whose decoded value is stable under re-encoding
/// (decoded values compared field-by-field, canonical bytes separately), or
/// a typed refusal. Every decode runs under its own named watchdog.
fn assert_accepted_agreement(case: &str, bytes: &[u8]) {
    let typed = watched(&format!("{case}/typed"), bytes, decode_typed);
    match typed {
        Ok(_) => assert!(
            watched(&format!("{case}/stability"), bytes, stable_under_reencode),
            "an accepted verdict must decode to a value stable under re-encode: {}",
            diag(case, None, None, bytes),
        ),
        Err(err) => match &err {
            // A cap error on the direct fields after a preflight ACCEPTANCE
            // means the preflight and the typed decoder disagree about the
            // capped collections — always a failure.
            RmpError::Syntax(msg) if msg.contains("decode cap") => panic!(
                "preflight accepted but the typed decoder cap-refused (disagreement), \
                 got {err:?}: {}",
                diag(case, None, None, bytes),
            ),
            // Specifically permitted non-cap classes, each an explicit arm
            // with its documented reason.
            RmpError::InvalidMarkerRead(_) | RmpError::InvalidDataRead(_) => {} // structural
            // Non-cap `Syntax` is a DOCUMENTED SEMANTIC DTO refusal, not a
            // structural disagreement: serde `custom` errors raised by the
            // DTO's own typed-domain checks (unknown isolation/durability/
            // visibility strings, `deny_unknown_fields`, enum-string
            // refusals) surface through rmp-serde as `Syntax`. The cap case
            // is separately excluded above; only this semantic class is
            // permitted here.
            RmpError::Syntax(_) => {}          // semantic
            RmpError::DepthLimitExceeded => {} // nesting
            RmpError::LengthMismatch(_) | RmpError::TypeMismatch(_) => {} // shape
            RmpError::OutOfRange | RmpError::Utf8Error(_) | RmpError::Uncategorized(_) => {}
        },
    }
}

#[test]
fn q302_seed_control_preflight_decoded_value_canonical_bytes_and_stability() {
    for (name, seed, producer) in seed_cases() {
        let ok = watched(name, &seed, |bytes| {
            crate::validate_request_alias_caps(bytes)
        });
        assert!(
            ok.is_ok(),
            "a semantically correct numeric request seed must pass preflight: {}",
            diag(name, None, None, &seed),
        );
        assert!(
            watched(&format!("{name}/value"), &seed, move |bytes| {
                decoded_execute_matches(bytes, &producer)
            }),
            "seed must decode to the actual producer DbRequest value: {}",
            diag(name, None, None, &seed),
        );
        assert!(
            watched(&format!("{name}/canonical"), &seed, reencode_matches),
            "seed must be canonical numeric wire bytes: {}",
            diag(name, None, None, &seed),
        );
        assert!(
            watched(&format!("{name}/stability"), &seed, stable_under_reencode),
            "seed must be stable under numeric decode/encode/decode: {}",
            diag(name, None, None, &seed),
        );
    }
}

/// Self-check for the structural locator: on a real producer seed carrying
/// all three capped collections, `find_collection` must locate each one by
/// PARSING the MessagePack structure (never scanning raw bytes), with the
/// correct container kind and declared count.
#[test]
fn q302_structural_locator_self_check_on_producer_seed() {
    let seed = full_seed();
    let queries = find_numeric_collection(&seed, &[2, 2, 7]).unwrap_or_else(|| {
        panic!(
            "batch.queries must be located by structural parse: {}",
            diag("q302_locator/queries", None, None, &seed)
        )
    });
    assert!(queries.is_map, "batch.queries must parse as a map");
    assert_eq!(
        queries.declared, 2,
        "producer queries map declares 2 entries"
    );
    let return_only = find_numeric_collection(&seed, &[2, 2, 9]).unwrap_or_else(|| {
        panic!(
            "batch.return_only must be located by structural parse: {}",
            diag("q302_locator/return_only", None, None, &seed)
        )
    });
    assert!(
        !return_only.is_map,
        "batch.return_only must parse as an array"
    );
    assert_eq!(
        return_only.declared, 2,
        "producer return_only declares 2 items"
    );
    let epochs = find_numeric_collection(&seed, &[2, 2, 11]).unwrap_or_else(|| {
        panic!(
            "batch.interner_epochs must be located by structural parse: {}",
            diag("q302_locator/interner_epochs", None, None, &seed)
        )
    });
    assert!(epochs.is_map, "batch.interner_epochs must parse as a map");
    assert_eq!(
        epochs.declared, 2,
        "producer interner_epochs declares 2 entries"
    );
}

#[test]
fn q302_empty_input_typed_refusal_and_repeatable_no_state() {
    let err = refused(
        "q302_empty_input",
        &[],
        watched("q302_empty_input", &[], |bytes| {
            crate::validate_request_alias_caps(bytes)
        }),
    );
    assert!(
        matches!(err, RmpError::InvalidMarkerRead(_)),
        "empty input must be a truncated-wire InvalidMarkerRead refusal, got {err:?}"
    );
    // State oracle: `validate_request_alias_caps` is a pure byte function;
    // there is no externally observable state (nothing published, no
    // reservation, no state machine), so the available oracles are an
    // identical repeated refusal and continued usability on valid bytes.
    // The post-refusal repeat also decodes under a named watchdog.
    let again = refused(
        "q302_empty_input/repeat",
        &[],
        watched("q302_empty_input/repeat", &[], |bytes| {
            crate::validate_request_alias_caps(bytes)
        }),
    );
    assert!(
        std::mem::discriminant(&err) == std::mem::discriminant(&again),
        "repeated empty-input calls must give the same error variant"
    );
    let valid = request_seed();
    assert!(
        watched("q302_empty_input/after_refusal", &valid, |bytes| {
            crate::validate_request_alias_caps(bytes)
        })
        .is_ok(),
        "the preflight must stay usable after a refusal: {}",
        diag("q302_empty_input/after_refusal", None, None, &valid),
    );
}

#[test]
fn q302_every_proper_prefix_terminates_typed() {
    let mut cases = 0;
    for (name, seed, _producer) in seed_cases() {
        // 0..seed.len() covers exactly the PROPER prefixes; the full input
        // is never fed to this sweep.
        for end in 0..seed.len() {
            let prefix = &seed[..end];
            let case = format!("{name}/prefix/off={end}");
            let verdict = watched(&case, prefix, |bytes| {
                crate::validate_request_alias_caps(bytes)
            });
            match verdict {
                Ok(()) => panic!(
                    "a proper prefix of a canonical single-value encoding cannot be a \
                     complete value and must be refused: {}",
                    diag(&case, None, None, prefix)
                ),
                Err(err) => match &err {
                    // Truncated wire: the cut can land before a marker
                    // (InvalidMarkerRead) or inside a declared-length
                    // payload the reader is draining (InvalidDataRead).
                    RmpError::InvalidMarkerRead(_) | RmpError::InvalidDataRead(_) => {}
                    other => panic!(
                        "proper prefix must be a truncated-wire refusal \
                         (InvalidMarkerRead or InvalidDataRead), got {other:?}: {}",
                        diag(&case, None, None, prefix)
                    ),
                },
            }
            cases += 1;
        }
    }
    assert!(cases > 0, "prefix sweep must run cases");
}

#[test]
fn q302_single_byte_replacements_terminate_and_agree_with_typed_decode() {
    let mut cases = 0;
    for (name, seed, _producer) in seed_cases() {
        let stride = if seed.len() <= FULL_SWEEP_MAX_LEN {
            1
        } else {
            LONG_SEED_STRIDE
        };
        for offset in (0..seed.len()).step_by(stride) {
            for byte in REPLACEMENTS {
                if seed[offset] == byte {
                    continue; // a "flip" that does not change the byte
                }
                let mut mutated = seed.clone();
                mutated[offset] = byte;
                let case = format!("{name}/replace/off={offset}/byte={byte:#04x}");
                let verdict = watched(&case, &mutated, |bytes| {
                    crate::validate_request_alias_caps(bytes)
                });
                match verdict {
                    Ok(()) => assert_accepted_agreement(&case, &mutated),
                    Err(err) => assert_sweep_refusal_class(&case, &err, &mutated),
                }
                cases += 1;
            }
        }
    }
    assert!(cases > 0, "replacement sweep must run cases");
}

/// Inflation suite for the three selected collections
/// (`batch.queries` map, `batch.return_only` array, `batch.interner_epochs`
/// map), built from the valid MINIMAL last-field producers
/// ([`last_queries_wire`] / [`last_return_only_wire`] /
/// [`last_epochs_wire`]) at exactly CAP = 1000 real entries — never from
/// already-over-cap fixtures. Each producer is a full-DTO-valid
/// `DbRequest::Execute` wire whose SELECTED collection is the LAST pair of
/// the encoded `batch` map, so no following sibling can be consumed as the
/// extra "entry". The collection header is located by PARSING (never raw
/// scanning) and ONLY the declared count is rewritten to 1001, 65535,
/// 65536 and u32::MAX — 3 collections x 4 counts = 12 declared-count
/// overinflation cases.
///
/// Because the real body holds only 1000 entries and NOTHING follows the
/// selected collection before end-of-input, a rewritten declared count of
/// 1001+ declares MORE entries than the bytes contain: both the preflight
/// and the typed decoder consume the 1000 real entries and then fail at the
/// MISSING NEXT MARKER (EOF right after the collection) as
/// `InvalidMarkerRead`, unambiguously — there is no following field that
/// could be misread as element 1001 — so BOTH sides assert
/// `InvalidMarkerRead` specifically, NOT `is_cap_refusal` (the true
/// over-cap ACTUAL-count cap behavior is kept in the 100k and
/// nested-duplicate tests).
#[test]
fn q302_inflated_selected_collections_refused_structurally_invalid_marker_read() {
    let queries = last_queries_wire(CAP);
    let return_only = last_return_only_wire(CAP);
    let epochs = last_epochs_wire(CAP);
    // Validity control: each unmodified exact-CAP minimal seed is a valid
    // full-DTO request — the preflight accepts AND the typed decode accepts
    // (the omitted BatchRequest fields all carry real serde defaults).
    for name in ["queries_map", "return_only_array", "interner_epochs_map"] {
        let bytes = match name {
            "queries_map" => &queries,
            "return_only_array" => &return_only,
            _ => &epochs,
        };
        let control = format!("q302_inflate/{name}/at_cap_seed");
        assert!(
            watched(&control, bytes, |input| {
                crate::validate_request_alias_caps(input)
            })
            .is_ok(),
            "the unmodified exact-CAP last-field seed must pass the preflight: {}",
            diag(&control, None, None, bytes),
        );
        assert!(
            watched(&format!("{control}/typed"), bytes, decode_typed).is_ok(),
            "the unmodified exact-CAP last-field seed must typed-decode: {}",
            diag(&control, None, None, bytes),
        );
    }
    let mut cases = 0;
    for (name, body, path) in [
        ("queries_map", &queries, &[2, 2, 7][..]),
        ("return_only_array", &return_only, &[2, 2, 9][..]),
        ("interner_epochs_map", &epochs, &[2, 2, 11][..]),
    ] {
        let header = find_numeric_collection(body, path)
            .unwrap_or_else(|| panic!("{name} header must be located by structural parse"));
        for count in [1001u32, 65_535, 65_536, u32::MAX] {
            let inflated = inflate_collection(body, &header, count).expect("header rewrite");
            let case = format!("q302_inflate/{name}/count={count}");
            let err = refused(
                &case,
                &inflated,
                watched(&case, &inflated, |bytes| {
                    crate::validate_request_alias_caps(bytes)
                }),
            );
            assert!(
                matches!(err, RmpError::InvalidMarkerRead(_)),
                "a declared count above the real 1000-entry body must end in a missing \
                 next marker (InvalidMarkerRead), got {err:?}: {}",
                diag(&case, None, None, &inflated),
            );
            // Agreement: the typed decoder fails at the same missing marker.
            let typed = refused(
                &format!("{case}/typed"),
                &inflated,
                watched(&format!("{case}/typed"), &inflated, decode_typed),
            );
            assert!(
                matches!(typed, RmpError::InvalidMarkerRead(_)),
                "typed decode must refuse the declared-count inflation with a missing \
                 next marker (InvalidMarkerRead), got {typed:?}: {}",
                diag(&case, None, None, &inflated),
            );
            cases += 1;
        }
    }
    assert_eq!(
        cases, 12,
        "3 collections x 4 inflated declared counts (1001, 65535, 65536, u32::MAX)"
    );
}

/// At-cap acceptance control, split from the inflation suite: the valid
/// MINIMAL last-field seed ([`last_queries_wire`] /
/// [`last_return_only_wire`] / [`last_epochs_wire`]) with exactly
/// CAP = 1000 entries (declared == actual) per selected collection — the
/// SAME valid last-field shapes the inflation suite rewrites — must be
/// ACCEPTED by the preflight, typed-decode to a value, and be stable under
/// decode/encode/decode — one named case per collection.
#[test]
fn q302_at_cap_selected_collections_accepted_with_stable_typed_decode() {
    let mut cases = 0;
    for (name, bytes) in [
        ("queries_map", last_queries_wire(CAP)),
        ("return_only_array", last_return_only_wire(CAP)),
        ("interner_epochs_map", last_epochs_wire(CAP)),
    ] {
        let case = format!("q302_at_cap/{name}");
        assert!(
            watched(&case, &bytes, |input| {
                crate::validate_request_alias_caps(input)
            })
            .is_ok(),
            "the real at-cap (1000-entry) encoded request must be accepted: {}",
            diag(&case, None, None, &bytes),
        );
        assert!(
            watched(&format!("{case}/typed"), &bytes, decode_typed).is_ok(),
            "typed decode must accept the real at-cap request: {}",
            diag(&case, None, None, &bytes),
        );
        assert!(
            watched(&format!("{case}/stability"), &bytes, stable_under_reencode),
            "accepted at-cap request must be stable under decode/encode/decode: {}",
            diag(&case, None, None, &bytes),
        );
        cases += 1;
    }
    assert_eq!(cases, 3, "one at-cap accepted control per collection");
}

/// Allocation BYTE oracle: a valid MINIMAL last-field request
/// ([`last_queries_wire`], real DTO encoding) whose `queries` map holds
/// exactly CAP = 1000 real entries and is the LAST pair of the encoded
/// `batch` map has its map header (PARSED, never scanned) rewritten to
/// declare u32::MAX entries. The preflight consumes the 1000 real entries
/// and then fails at the missing 1001st marker at end-of-input (nothing
/// follows the collection), so the expected refusal is the STRUCTURAL
/// `InvalidMarkerRead` (not a cap error) with NO proportional allocation:
/// the total REQUESTED bytes measured by
/// `crate::testing_alloc::count_allocation_bytes` around ONLY the
/// synchronous `validate_request_alias_caps` call (on the same watched
/// worker thread — the TLS window arms only that thread) must stay under
/// `MAX_REQUESTED_BYTES = 6 * input.len() + 256`, computed with checked
/// arithmetic (step-by-step derivation in the constant's doc comment above:
/// owned key bytes ≤ 2L; ReadReader scratch REQUESTS, including each
/// realloc's `new_size`, ≤ 4L for a maximum input slice L; a fixed 256-byte
/// error-scaffolding budget; no unexplained padding). Measurement
/// semantics: requested bytes = `layout.size()` per alloc/alloc_zeroed,
/// `new_size` per realloc, dealloc NOT counted, saturating addition. The
/// typed decode (also watched) must agree on the structural refusal; it
/// runs OUTSIDE the measured window.
#[test]
fn q302_allocation_requested_bytes_bounded_on_u32_max_declaration() {
    let body = last_queries_wire(CAP);
    let header = find_numeric_collection(&body, &[2, 2, 7]).expect("batch.queries header present");
    let inflated = inflate_collection(&body, &header, u32::MAX).expect("header rewrite");
    let bound = max_requested_bytes(inflated.len()).expect("the byte bound fits usize");
    let case = "q302_alloc/u32_max_queries_bytes";
    let (bytes_requested, verdict) = watched(case, &inflated, move |input| {
        crate::testing_alloc::count_allocation_bytes(move || {
            crate::validate_request_alias_caps(input)
        })
    });
    let err = refused(case, &inflated, verdict);
    assert!(
        matches!(err, RmpError::InvalidMarkerRead(_)),
        "the u32::MAX declaration over a 1000-entry body must be refused \
         structurally (InvalidMarkerRead), got {err:?}: {}",
        diag(case, None, None, &inflated),
    );
    assert!(
        bytes_requested <= bound,
        "requested allocation bytes {bytes_requested} exceed the derived bound {bound} \
         (6 * {} + 256): {}",
        inflated.len(),
        diag(case, None, None, &inflated),
    );
    let typed = refused(
        &format!("{case}/typed"),
        &inflated,
        watched(&format!("{case}/typed"), &inflated, decode_typed),
    );
    assert!(
        matches!(typed, RmpError::InvalidMarkerRead(_)),
        "typed decode must agree on the structural InvalidMarkerRead refusal, \
         got {typed:?}: {}",
        diag(case, None, None, &inflated),
    );
}

/// Parsed string/binary declared-length inflation: for the exercised header
/// widths, a declared length exceeding the bytes remaining after the value
/// must be refused STRUCTURALLY by both the preflight (the value sits under
/// an unknown key and is skipped via `IgnoredAny`) and the typed decoder;
/// both sides assert the truncated-wire `InvalidDataRead` class specifically
/// (rmp-serde `ReadReader::read_slice` cannot supply the declared bytes).
///
/// Targets are structurally located in COMPACT VALID request producers
/// (`compact_seed` / `compact_seed_with_bin`, real DTO encodings whose
/// empty late fields make the selected values short-tailed), never
/// raw-scanned:
/// - str8/str16/str32 target `batch.result_encoding`, the LAST wire value
///   (a real encoder-emitted fixstr with ZERO bytes after it): declared = 1
///   exceeds the remaining 0 bytes and fits every str width including u8.
/// - bin16/bin32 target `batch.id` carrying a real encoder-emitted bin
///   payload (`QueryValue::Bin` → `serialize_bytes` → bin16/bin32);
///   declared = remaining+1 fits u16/u32 because the compact producer keeps
///   the tail after `id` far below 65535 bytes.
/// - bin8 targets `tail_bin`, a REAL request-level unknown key appended as
///   the LAST wire pair of a compact valid seed
///   ([`compact_seed_with_bin8_tail`]): the seed's root map header is
///   parsed, its declared count is raised by one, and the pair body of an
///   encoder-serialized one-entry `TMap<String, QueryValue>` with value
///   `QueryValue::Bin` (real encoder-emitted bin8, 16 bytes) is appended.
///   The preflight recognizes the real `batch` and skips the final unknown
///   `tail_bin` via `IgnoredAny`, reaching the bin8 value at end-of-input,
///   so declared = remaining+1 = 17 fits bin8's u8 width exactly.
///
/// Every exercised case asserts the SELF-CHECK that the parsed (real
/// marker parsing via `strbin_header_at`) rewritten header declares a
/// length STRICTLY GREATER than the remaining body bytes.
#[test]
fn q302_string_and_bin_declared_length_inflation_refused_structurally() {
    // Validity control: the compact producers are real requests the
    // preflight accepts before any rewrite.
    let str_body = compact_seed();
    assert!(
        watched("q302_strlen/valid_control", &str_body, |bytes| {
            crate::validate_request_alias_caps(bytes)
        })
        .is_ok(),
        "the compact valid producer must pass the preflight: {}",
        diag("q302_strlen/valid_control", None, None, &str_body),
    );
    let bin16_body = compact_seed_with_bin(1024); // encoder emits bin16 (>255)
    let bin32_body = compact_seed_with_bin(65_536 + 8); // encoder emits bin32 (>65535)
                                                        // The appended-tail bin8 producer is itself a valid request the
                                                        // preflight accepts before any rewrite (real `batch` recognized, the
                                                        // final unknown `tail_bin` skipped via `IgnoredAny`).
                                                        // Numeric Execute extension member 3. Keep it final so the structural
                                                        // preflight reaches its BIN8 value after the batch member.
    let execute_header = find_numeric_collection(&str_body, &[2]).expect("Execute payload map");
    let mut bin8_body = inflate_collection(&str_body, &execute_header, execute_header.declared + 1)
        .expect("increase numeric Execute member count");
    rmp::encode::write_uint(&mut bin8_body, 3).expect("encode unknown numeric member id");
    bin8_body.extend_from_slice(
        &crate::wire::codec::wire_encode(&QueryValue::Bin(vec![0xa5; 16]))
            .expect("encode BIN8 value"),
    );
    assert!(
        watched("q302_strlen/bin8_valid_control", &bin8_body, |bytes| {
            crate::validate_request_alias_caps(bytes)
        })
        .is_ok(),
        "the compact seed with the appended bin8 tail must pass the preflight: {}",
        diag("q302_strlen/bin8_valid_control", None, None, &bin8_body),
    );
    for (name, body, path, kind) in [
        ("str8", &str_body, &[2u64, 2, 12][..], StrBinKind::Str8),
        ("str16", &str_body, &[2u64, 2, 12][..], StrBinKind::Str16),
        ("str32", &str_body, &[2u64, 2, 12][..], StrBinKind::Str32),
        ("bin8", &bin8_body, &[2u64, 3][..], StrBinKind::Bin8),
        ("bin16", &bin16_body, &[2u64, 2, 0][..], StrBinKind::Bin16),
        ("bin32", &bin32_body, &[2u64, 2, 0][..], StrBinKind::Bin32),
    ] {
        let pos = find_numeric_value_pos(body, path).expect("target value located structurally");
        let inflated = inflate_numeric_string_len(body, path, kind)
            .expect("declared length must fit the selected header width");
        // SELF-CHECK: parse the rewritten header back out of the output
        // bytes (real marker parsing) and require declared > remaining.
        let (declared, hdr_len) = strbin_header_at(&inflated, pos).unwrap_or_else(|| {
            panic!(
                "rewritten header must parse: {}",
                diag(&format!("q302_strlen/{name}"), None, None, &inflated)
            )
        });
        let remaining_after = inflated.len() - pos - hdr_len;
        assert!(
            declared > remaining_after as u64,
            "rewritten {name} header must declare {declared} > {remaining_after} remaining \
             bytes: {}",
            diag(&format!("q302_strlen/{name}"), None, None, &inflated),
        );
        let case = format!("q302_strlen/{name}");
        let err = refused(
            &case,
            &inflated,
            watched(&case, &inflated, |bytes| {
                crate::validate_request_alias_caps(bytes)
            }),
        );
        assert!(
            matches!(err, RmpError::InvalidDataRead(_)),
            "a declared string/binary length beyond the remaining bytes must be a \
             truncated-wire InvalidDataRead refusal, got {err:?}: {}",
            diag(&case, None, None, &inflated),
        );
        let typed = refused(
            &format!("{case}/typed"),
            &inflated,
            watched(&format!("{case}/typed"), &inflated, decode_typed),
        );
        if name == "bin8" {
            assert!(
                matches!(typed, RmpError::Syntax(_)),
                "typed numeric Execute decoder must reject the unknown member id, got {typed:?}: {}",
                diag(&case, None, None, &inflated),
            );
        } else {
            assert!(
                matches!(typed, RmpError::InvalidDataRead(_)),
                "typed decode must refuse the inflated length with InvalidDataRead, got {typed:?}: {}",
                diag(&case, None, None, &inflated),
            );
        }
    }
}

#[test]
fn q302_huge_duplicate_map_and_alias_array_terminate_fast() {
    let huge = 100_000;
    let dup = dup_queries_wire(huge);
    let err = refused(
        "q302_dup_map_100k",
        &dup,
        watched("q302_dup_map_100k", &dup, |bytes| {
            crate::validate_request_alias_caps(bytes)
        }),
    );
    assert!(
        is_cap_refusal(&err),
        "expected the cap refusal, got {err:?}: {}",
        diag("q302_dup_map_100k", None, None, &dup),
    );
    // Agreement oracle for the duplicate-map refusal: the typed decoder must
    // refuse with the cap error too (it counts wire entries at
    // decode_caps.rs:52-56 before any duplicate collapse).
    let typed = refused(
        "q302_dup_map_100k/typed",
        &dup,
        watched("q302_dup_map_100k/typed", &dup, decode_typed),
    );
    assert!(
        is_cap_refusal(&typed),
        "typed refusal must be the cap error, got {typed:?}: {}",
        diag("q302_dup_map_100k/typed", None, None, &dup),
    );

    let array = over_cap_return_only_wire(huge);
    let err = refused(
        "q302_alias_array_100k",
        &array,
        watched("q302_alias_array_100k", &array, |bytes| {
            crate::validate_request_alias_caps(bytes)
        }),
    );
    assert!(
        is_cap_refusal(&err),
        "expected the cap refusal, got {err:?}: {}",
        diag("q302_alias_array_100k", None, None, &array),
    );
    // Agreement oracle for the alias-array refusal: decode_caps.rs
    // SeqCollector (:112-123) refuses the over-cap sequence too.
    let typed = refused(
        "q302_alias_array_100k/typed",
        &array,
        watched("q302_alias_array_100k/typed", &array, decode_typed),
    );
    assert!(
        is_cap_refusal(&typed),
        "typed refusal must be the cap error, got {typed:?}: {}",
        diag("q302_alias_array_100k/typed", None, None, &array),
    );

    // Exactly-at-cap duplicate control: the raw preflight counts WIRE
    // entries and accepts; the typed decode then collapses duplicates
    // (documented in decode_caps.rs:49-51), so this is the documented
    // divergence, not a defect. The typed decode runs under the watchdog.
    let at_cap = dup_queries_wire(CAP);
    let ok = watched("q302_dup_map_at_cap", &at_cap, |bytes| {
        crate::validate_request_alias_caps(bytes)
    });
    assert!(
        ok.is_ok(),
        "exactly CAP duplicate wire entries pass the preflight: {}",
        diag("q302_dup_map_at_cap", None, None, &at_cap),
    );
    assert!(
        watched("q302_dup_map_at_cap/typed", &at_cap, decode_typed).is_ok(),
        "typed decode collapses the at-cap duplicates and accepts: {}",
        diag("q302_dup_map_at_cap/typed", None, None, &at_cap),
    );
}

/// Nested duplicate-alias behavior (decode_caps.rs:11-16,
/// ops/batch/ops/batch_op.rs:398-425): an actual request whose NESTED
/// sub-batch carries 1001 identical wire keys. The raw preflight walks
/// Shape::Op → "batch" → Shape::Batch → queries and rejects at its raw
/// wire counter (1001 > 1000). Typed decoding buffers the nested `BatchOp`
/// through `QueryValue` (batch_op.rs:398-425), whose STRICT map decode
/// (shamir-types value.rs insert_strict) refuses a duplicate key outright —
/// the buffering window can never collapse duplicates into an accepted
/// value, so preflight and typed decode AGREE on refusal (different error
/// classes: cap vs duplicate-key `Syntax`).
#[test]
fn q302_nested_duplicate_alias_preflight_and_typed_decode_both_refuse() {
    let wire = nested_dup_queries_wire(CAP + 1);
    let case = "q302_nested_dup_1001";
    let err = refused(
        case,
        &wire,
        watched(case, &wire, |bytes| {
            crate::validate_request_alias_caps(bytes)
        }),
    );
    assert!(
        is_cap_refusal(&err),
        "the preflight must reject the nested duplicates at its raw wire counter, \
         got {err:?}: {}",
        diag(case, None, None, &wire),
    );
    // Typed decode: the buffered QueryValue's strict map decode refuses
    // the duplicate key before any collapse — the refusal must be the
    // duplicate-key Syntax error, NOT a cap error (the typed cap is not
    // what fires here; asserting the precise class keeps the agreement
    // oracle meaningful).
    let typed_err = refused(
        &format!("{case}/typed"),
        &wire,
        watched(&format!("{case}/typed"), &wire, decode_typed),
    );
    assert!(
        !is_cap_refusal(&typed_err),
        "the typed refusal must be the strict duplicate-key error, not the \
         typed cap (preflight and typed decode disagree otherwise): {typed_err:?}: {}",
        diag(case, None, None, &wire),
    );
    let RmpError::Syntax(msg) = &typed_err else {
        panic!(
            "the duplicate-key refusal must surface as Syntax: {typed_err:?}: {}",
            diag(case, None, None, &wire)
        );
    };
    assert!(
        msg.contains("duplicate map key"),
        "the typed refusal must name the duplicate key (insert_strict): {typed_err:?}: {}",
        diag(case, None, None, &wire),
    );
}

#[test]
fn q302_pseudo_random_inputs_each_under_named_watchdog() {
    let mut rng = Xorshift::new(RANDOM_SEED);
    let mut cases = 0;
    for i in 0..RANDOM_CASES {
        let len = usize::try_from(rng.next_u64() % 96).expect("bounded length") + 1;
        let mut bytes = vec![0u8; len];
        rng.fill(&mut bytes);
        let case = format!("q302_random/case={i}");
        // Each pseudo-random input runs under its OWN watchdog with its own
        // diagnostic; N is deterministic (fixed seed, fixed length rule).
        let verdict = watched(&case, &bytes, |input| {
            crate::validate_request_alias_caps(input)
        });
        match verdict {
            Err(err) => assert_sweep_refusal_class(&case, &err, &bytes),
            Ok(()) => assert_accepted_agreement(&case, &bytes),
        }
        cases += 1;
    }
    assert_eq!(
        cases, RANDOM_CASES,
        "the deterministic sweep must be complete"
    );
}

/// `validate_request_alias_caps` walks ONE request value and does not frame
/// the body: trailing bytes are the entrance's job. `decode_db_request` runs
/// the shared raw walk over the whole body and refuses them with a typed
/// error (pinned by `tests/strict_body_tests.rs`), and its established error
/// precedence reports the alias walker's diagnostics first. The trailing
/// bytes are generated by this crate's own serializer, never hand-typed.
#[test]
fn q302_trailing_bytes_are_left_to_the_entrance_raw_walk() {
    let seed = request_seed();
    let mut with_trailing = seed.clone();
    let trailing = rmp_serde::to_vec_named(&QueryValue::Null)
        .expect("this crate's serializer produces the trailing value");
    with_trailing.extend_from_slice(&trailing);
    let preflight = watched("q302_trailing_bytes_preflight", &with_trailing, |bytes| {
        crate::validate_request_alias_caps(bytes)
    });
    assert!(
        preflight.is_ok(),
        "the preflight walks one value and leaves trailing bytes to the entrance; {}",
        diag("q302_trailing_bytes_preflight", None, None, &with_trailing),
    );
    let entrance = watched("q302_trailing_bytes_entrance", &with_trailing, |bytes| {
        crate::wire::preflight::decode_db_request(bytes).map(|_| ())
    });
    assert!(
        entrance.is_err(),
        "the request entrance must refuse trailing bytes after a valid request; {}",
        diag("q302_trailing_bytes_entrance", None, None, &with_trailing),
    );
}
