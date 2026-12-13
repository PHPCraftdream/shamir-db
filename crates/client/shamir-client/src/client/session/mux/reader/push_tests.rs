//! Hostile numeric-push demux oracles: the §2/§2-refusal byte corpus from
//! report 451, run against the real `decode_frame` classification and the
//! lane-1 strict push decoder. Every accepted frame must equal the
//! producer control exactly; every listed refusal must yield `None`
//! (protocol close), never a garbled named envelope.

use shamir_connect::common::push_envelope::PushKind;

use super::super::hostile_input::reader_tests::{hex, Rng};
use super::{decode_frame, DemuxResult};

fn hex_bytes(s: &str) -> Vec<u8> {
    let clean: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    (0..clean.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&clean[i..i + 2], 16).expect("test hex literal"))
        .collect()
}

fn expect_numeric_push(case: &str, input: &[u8], sub: u64, seq: u64, kind: PushKind) {
    let result = decode_frame(input);
    let Some(DemuxResult::Push(envelope)) = result else {
        panic!("case={case} input={} refused (red finding)", hex(input));
    };
    assert_eq!(
        envelope.push,
        kind,
        "case={case} input={}: decoded kind={:?}, expected {kind:?}",
        hex(input)
    );
    assert_eq!(
        envelope.sub,
        sub,
        "case={case} input={}: decoded sub={}, expected {sub}",
        hex(input)
    );
    assert_eq!(
        envelope.seq,
        seq,
        "case={case} input={}: decoded seq={}, expected {seq}",
        hex(input)
    );
}

fn expect_refused(case: &str, input: &[u8]) {
    let result = decode_frame(input);
    assert!(
        result.is_none(),
        "case={case} input={} accepted (red finding)",
        hex(input)
    );
}

/// §2 outer vectors: Event with a bin, Gap with a position, the three
/// controls, an unknown-position Gap and an immediately following Closed
/// at the same seq.
#[test]
fn section2_outer_vectors_decode_exactly() {
    expect_numeric_push(
        "event-with-bin",
        &hex_bytes("8400000101020203c403010203"),
        1,
        2,
        PushKind::Event,
    );
    expect_numeric_push(
        "gap-at-50",
        &hex_bytes("840001010102640432"),
        1,
        100,
        PushKind::Gap,
    );
    expect_numeric_push(
        "slow-consumer",
        &hex_bytes("83000201010202"),
        1,
        2,
        PushKind::SlowConsumer,
    );
    expect_numeric_push("ready", &hex_bytes("83000301010202"), 1, 2, PushKind::Ready);
    expect_numeric_push(
        "closed",
        &hex_bytes("83000401010202"),
        1,
        2,
        PushKind::Closed,
    );
    expect_numeric_push(
        // Shared vector `subpush-gap-unknown-at` (numeric_vectors.json):
        // Gap without `at` carries {kind, sub, seq=100}.
        "gap-without-at",
        &hex_bytes("83000101010264"),
        1,
        100,
        PushKind::Gap,
    );
    expect_numeric_push(
        // Shared vector shape: Closed at the SAME seq 100.
        "gap-then-closed-same-seq",
        &hex_bytes("83000401010264"),
        1,
        100,
        PushKind::Closed,
    );
}

/// A legal WIDER unsigned marker is accepted (no shortest-form
/// requirement): the kind FIELD ID as uint8 `cc 00`, value 3 = Ready
/// (shared vector shape).
#[test]
fn wider_kind_marker_is_accepted() {
    expect_numeric_push(
        "wider-kind-marker",
        &hex_bytes("83cc000301010202"),
        1,
        2,
        PushKind::Ready,
    );
}

/// Routing-width oracle: Ready on sub 2^53+1 with seq u64::MAX.
#[test]
fn routing_width_ids_survive() {
    expect_numeric_push(
        "routing-width",
        &hex_bytes("83000301cf002000000000000102cfffffffffffffffff"),
        0x0020_0000_0000_0001,
        u64::MAX,
        PushKind::Ready,
    );
}

/// The named producer Event twin still demuxes through the named path
/// (string-keyed map, unchanged behavior).
#[test]
fn named_producer_event_still_routes() {
    let named = hex_bytes("84a470757368a56576656e74a373756201a373657102a464617461c403010203");
    let Some(DemuxResult::Push(envelope)) = decode_frame(&named) else {
        panic!("named event refused: {}", hex(&named));
    };
    assert_eq!(envelope.push, PushKind::Event);
    assert_eq!(envelope.sub, 1);
    assert_eq!(envelope.seq, 2);
    assert_eq!(envelope.data.as_deref(), Some(&[1u8, 2, 3][..]));
}

/// §2 mandatory push refusals: unknown kind, duplicate field, string and
/// signed keys, positional arrays, trailing bytes, data-shape violations,
/// mixed roles, and nil optionals.
#[test]
fn section2_push_refusals() {
    expect_refused("unknown-kind", &hex_bytes("83000501010202"));
    expect_refused("duplicate-sub-missing-seq", &hex_bytes("83000301010102"));
    expect_refused("string-zero-key", &hex_bytes("83a1300301010202"));
    expect_refused("signed-field-id", &hex_bytes("83d0000301010202"));
    expect_refused("positional-array", &hex_bytes("93030102"));
    expect_refused("trailing-byte", &hex_bytes("8300030101020200"));
    // Event `data` as an array of byte integers, not a bin.
    expect_refused(
        "event-data-as-array",
        &hex_bytes("840000010102020393010203"),
    );
    // Mixed named rid + push: string-keyed map with a rid — the named path
    // has no push role; refused.
    expect_refused(
        "mixed-rid-and-push",
        &hex_bytes("82a372696401a470757368a56576656e74"),
    );
    // Data on a control frame.
    expect_refused("data-on-closed", &hex_bytes("8400040101020203c40101"));
    // Gap position on an Event.
    expect_refused(
        "gap-field-on-event",
        &hex_bytes("8500000101020203c40201010405"),
    );
    // Absent Event data.
    expect_refused("absent-event-data", &hex_bytes("83000001010202"));
    // Present-nil numeric optionals (absent, never nil, in the typed profile).
    expect_refused("nil-gap-optional", &hex_bytes("8500010101026404c0"));
    // Empty map and non-map roots are not push candidates.
    expect_refused("empty-map", &hex_bytes("80"));
    expect_refused("bare-uint-root", &hex_bytes("07"));
}

/// Pseudo-random frames (fixed-seed xorshift) never decode: classification
/// or strict push decoding refuses each one.
#[test]
fn random_frames_are_refused() {
    let mut rng = Rng(0xfeed_beef_c0ff_ee11);
    for index in 0..32 {
        let size = (rng.next() as usize) % 96;
        let mut input = Vec::with_capacity(size);
        for _ in 0..size {
            input.push(rng.next() as u8);
        }
        let result = decode_frame(&input);
        assert!(
            result.is_none(),
            "random case={index} input={} accepted",
            hex(&input)
        );
    }
}
