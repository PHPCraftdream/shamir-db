//! Hostile-input corpus tests for the `ResumeProofInit` FIRST-frame
//! branch of `handle_connection` (`handshake.rs:795-821`), driving the
//! actual entry point like `dispatch_hostile_tests` but kept as a
//! separate topical sibling so `dispatch_hostile_tests.rs` stays under
//! the 1 000-line folder limit.
//!
//! Scope: FIXED-SEED random corpus and declared `client_nonce` bin
//! lengths ONLY — prefixes and single-byte replacements are covered by
//! `dispatch_hostile_tests.rs` (`resume_proof_init_prefixes_get_no_response`,
//! `resume_proof_init_replacements_answer_or_stay_silent`). Every case
//! runs the actual `handle_connection` under its own watchdog with a
//! ≤128-byte hex input label; an inflated wrong nonce length or an
//! invalid frame must be a SILENT refusal (no response, no session, no
//! `auth_success`); an accepted valid-shape frame must be answered by a
//! strictly-verifying `ResumeProofOkWire` signed over the EXACT decoded
//! nonce.
//!
//! Nesting-bomb scope note: the top-level-array nesting bomb is
//! necessarily rejected at the OUTER type/shape — `ResumeProofInit` has
//! a single `serde_bytes` field and `deny_unknown_fields`
//! (`session/wire.rs:123-128`), so no unknown field is ever deserialized
//! as an ignored value and the parser never recurses into the bomb. That
//! outer-shape rejection is therefore NOT evidence of recursion or
//! bounded recursive parsing, and the proof-preamble tests in this file
//! do NOT check recursive depth; the genuine recursion coverage (an
//! unknown map field recursed as `IgnoredAny` and refused by rmp-serde's
//! `depth_count!` guard) lives in `dispatch_hostile_tests.rs`,
//! `resume_hostile_tests.rs` and the token loop envelope corpus.

use std::sync::Arc;

use shamir_connect::common::crypto::ed25519_verify_strict;
use shamir_connect::common::identity::resume_proof_message;

use crate::connection::handle_connection;
use crate::connection::wire::{ResumeProofInit, ResumeProofOkWire};

use super::dispatch_fixture::{
    duplex, hex_head, peer_addr, random_frames, with_watchdog, FixtureCores, XorShift, CASE_BUDGET,
};

/// Read the REAL packed producer header of a `ResumeProofInit` seed:
/// `rmp_serde::to_vec` of the 1-field struct is fixarray(1) + bin8, so
/// the nonce bin header starts at offset 1. Returns
/// `(field_start, payload_start)` — the header spans
/// `field_start..payload_start` (bin marker + declared length bytes) and
/// the payload starts at `payload_start`. `None` when the frame does not
/// carry that exact producer shape.
fn locate_packed_nonce_bin(frame: &[u8]) -> Option<(usize, usize)> {
    if frame.first() != Some(&0x91) {
        return None;
    }
    let marker = *frame.get(1)?;
    let len_width = match marker {
        0xC4 => 1usize,
        0xC5 => 2,
        0xC6 => 4,
        _ => return None,
    };
    let field_start = 1usize;
    let payload_start = field_start + 1 + len_width;
    if payload_start > frame.len() {
        return None;
    }
    Some((field_start, payload_start))
}

/// Rewrite the REAL bin header located by [`locate_packed_nonce_bin`] so
/// it declares `new_len` bytes, keeping the original payload bytes. A
/// declared length equal to the original is byte-identical; any other
/// length is re-encoded at its minimal marker-compatible width
/// (`0xC4`+u8, `0xC5`+u16be, `0xC6`+u32be — rmp's `write_bin_len`
/// widths). `None` when the shape does not parse or `new_len` does not
/// fit any bin header.
fn inflate_packed_nonce_len(frame: &[u8], new_len: u64) -> Option<Vec<u8>> {
    let (field_start, payload_start) = locate_packed_nonce_bin(frame)?;
    let marker = frame[field_start];
    let orig_width = match marker {
        0xC4 => 1usize,
        0xC5 => 2,
        0xC6 => 4,
        _ => return None,
    };
    let end = field_start + 1 + orig_width;
    if end > frame.len() {
        return None;
    }
    let orig_declared = match orig_width {
        1 => u64::from(frame[field_start + 1]),
        2 => u64::from(u16::from_be_bytes([
            frame[field_start + 1],
            frame[field_start + 2],
        ])),
        _ => u64::from(u32::from_be_bytes([
            frame[field_start + 1],
            frame[field_start + 2],
            frame[field_start + 3],
            frame[field_start + 4],
        ])),
    };
    if orig_declared == new_len {
        return Some(frame.to_vec());
    }
    let mut out = Vec::with_capacity(frame.len() + 4);
    out.extend_from_slice(&frame[..field_start]);
    if let Ok(len) = u8::try_from(new_len) {
        out.push(0xC4);
        out.push(len);
    } else if let Ok(len) = u16::try_from(new_len) {
        out.push(0xC5);
        out.extend_from_slice(&len.to_be_bytes());
    } else {
        let len = u32::try_from(new_len).ok()?;
        out.push(0xC6);
        out.extend_from_slice(&len.to_be_bytes());
    }
    out.extend_from_slice(&frame[payload_start..]);
    Some(out)
}

/// Producer seed for the proof preamble (crate encoder, packed — the
/// exact 1-field positional shape the production branch decodes), nonce
/// seeded deterministically from `seed` with the fixture PRNG.
fn proof_seed(seed: u64) -> Vec<u8> {
    let mut rng = XorShift::new(seed);
    let nonce: Vec<u8> = (0..32).map(|_| rng.next_byte()).collect();
    rmp_serde::to_vec(&ResumeProofInit {
        client_nonce: nonce,
    })
    .expect("encode ResumeProofInit seed")
}

/// Read the REAL packed top-level array header of a `ResumeProofInit`
/// producer frame: `(marker, declared_count, header_width_in_bytes)` at
/// offset 0. `None` when the frame is empty or does not start with an
/// array marker.
fn read_array_header(frame: &[u8]) -> Option<(u8, usize, usize)> {
    let &marker = frame.first()?;
    let (count, width) = match marker {
        0x90..=0x9F => (usize::from(marker & 0x0F), 1),
        0xDC => (
            usize::from(u16::from_be_bytes([*frame.get(1)?, *frame.get(2)?])),
            3,
        ),
        0xDD => (
            usize::try_from(u32::from_be_bytes([
                *frame.get(1)?,
                *frame.get(2)?,
                *frame.get(3)?,
                *frame.get(4)?,
            ]))
            .ok()?,
            5,
        ),
        _ => return None,
    };
    Some((marker, count, width))
}

/// Rewrite the REAL packed top-level array header of `frame` so it
/// declares `new_count` elements, keeping every body byte unchanged
/// (elements the header now claims but the body does not carry are
/// simply missing — the hostile shape "declared count exceeds available
/// elements"). The replacement header is the minimal-width encoding of
/// `new_count` (fixarray ≤ 15, array16 ≤ 65 535, array32 otherwise).
/// `None` when the frame does not start with an array header.
fn rewrite_array_count(frame: &[u8], new_count: usize) -> Option<Vec<u8>> {
    let (_, _, old_width) = read_array_header(frame)?;
    let mut out = Vec::with_capacity(frame.len() + 4);
    match new_count {
        0..=15 => {
            out.push(0x90 | u8::try_from(new_count).ok()?);
        }
        16..=65_535 => {
            out.push(0xDC);
            out.extend_from_slice(&u16::try_from(new_count).ok()?.to_be_bytes());
        }
        _ => {
            let n = u32::try_from(new_count).ok()?;
            out.push(0xDD);
            out.extend_from_slice(&n.to_be_bytes());
        }
    }
    out.extend_from_slice(&frame[old_width..]);
    Some(out)
}

/// Assert the first written frame is a genuine `ResumeProofOkWire` whose
/// signature verifies (strict Ed25519) over
/// `resume_proof_message(observed_nonce, exporter)` with the fixture
/// exporter `[0u8; 32]` and the fixture identity's CURRENT key.
fn assert_proof_ok_for(
    written: &[Vec<u8>],
    observed_nonce: &[u8; 32],
    cores: &FixtureCores,
    case: &str,
) {
    assert!(
        !written.is_empty(),
        "{case}: accepted preamble got no ResumeProofOkWire"
    );
    let ok: ResumeProofOkWire = rmp_serde::from_slice(&written[0])
        .unwrap_or_else(|e| panic!("{case}: first frame is not a ResumeProofOkWire: {e}"));
    assert_eq!(
        ok.server_pub_key.as_slice(),
        cores.identity.current_pub().as_slice(),
        "{case}: proof response carries a foreign server pub key"
    );
    let sig: [u8; 64] =
        ok.signature.as_slice().try_into().unwrap_or_else(|_| {
            panic!("{case}: signature is {} bytes, not 64", ok.signature.len())
        });
    let msg = resume_proof_message(observed_nonce, &[0u8; 32]);
    assert!(
        ed25519_verify_strict(&cores.identity.current_pub(), &msg, &sig),
        "{case}: proof signature does not verify over the decoded nonce"
    );
}

/// Drive ONE `handle_connection` with `frame` as the first frame under
/// the fixture watchdog. The EXPECTED verdict is supplied by the CALLER:
/// `Some(nonce)` means the frame must be accepted and answered by exactly
/// one strictly verified `ResumeProofOkWire` signed over EXACTLY that
/// caller-supplied nonce; `None` means the frame must be a SILENT
/// refusal (no frames). The expected verdict is NEVER inferred by
/// decoding the mutated frame with the same rmp decoder under test (the
/// red-oracle antipattern); callers derive it from the producer bytes
/// they generated. Termination, close, session/audit state and (for
/// `Some`) the strict signature over the expected nonce are always
/// checked.
fn proof_frame_case(
    cores: &Arc<FixtureCores>,
    frame: Vec<u8>,
    expected: Option<[u8; 32]>,
    case: String,
) {
    let input = hex_head(&frame);
    let label = format!("{case}; input={input}");
    let cores_ref = Arc::clone(cores);
    let case_label = label.clone();
    let (_written, terminated, closed) = with_watchdog(case_label.clone(), move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("case runtime");
        runtime.block_on(async {
            let (framer, mut peer) = duplex();
            let task = tokio::spawn(handle_connection(
                cores_ref.connection(),
                peer_addr(),
                framer,
                [0u8; 32],
            ));
            peer.send_frame(frame, &case_label);
            peer.close_inbound();
            let terminated = tokio::time::timeout(CASE_BUDGET, task)
                .await
                .map(|j| j.is_ok())
                .unwrap_or(false);
            let mut written = Vec::new();
            while let Ok(frame) = peer.try_recv_frame() {
                written.push(frame);
            }
            let closed = peer.is_closed();
            if let Some(nonce) = expected {
                assert_proof_ok_for(&written, &nonce, &cores_ref, &case_label);
                assert_eq!(
                    written.len(),
                    1,
                    "{case_label}: accepted preamble must answer exactly one frame"
                );
            } else {
                assert!(
                    written.is_empty(),
                    "{case_label}: invalid/inflated preamble produced {} frames; first hex={}",
                    written.len(),
                    hex_head(written.first().map_or(&[][..], Vec::as_slice))
                );
            }
            assert!(
                !cores_ref
                    .appender
                    .event_names()
                    .contains(&"auth_success".to_owned()),
                "{case_label}: preamble left an auth_success audit entry"
            );
            assert!(
                cores_ref.session_store.is_empty(),
                "{case_label}: preamble published a session"
            );
            (written, terminated, closed)
        })
    });
    assert!(terminated, "{label}: handle_connection did not terminate");
    assert!(closed, "{label}: connection was not closed");
}

/// Locator control over the REAL producer header: the packed seed is
/// fixarray(1) + bin8 with the encoded declared length; a same-length
/// (32) rewrite is byte-identical — hence EXCLUDED from the hostile
/// length corpus — and a changed length re-encodes at minimal width with
/// the payload preserved verbatim.
#[test]
fn packed_nonce_locator_control() {
    let seed = proof_seed(0xA11CE);
    let (fs, ps) = locate_packed_nonce_bin(&seed).expect("producer packed nonce header");
    assert_eq!(seed[fs], 0xC4, "producer nonce must be bin8");
    assert_eq!(usize::from(seed[fs + 1]), 32, "declared length must be 32");
    assert_eq!(ps - fs, 2, "bin8 header width is 2");
    let same = inflate_packed_nonce_len(&seed, 32).expect("same-length rewrite");
    assert_eq!(same, seed, "same declared length must be byte-identical");
    let changed = inflate_packed_nonce_len(&seed, 33).expect("changed-length rewrite");
    let (fs2, ps2) = locate_packed_nonce_bin(&changed).expect("rewritten header must relocate");
    assert_eq!(
        usize::from(changed[fs2 + 1]),
        33,
        "rewritten declared length"
    );
    assert_eq!(ps2 - fs2, 2, "33 keeps minimal bin8 width");
    assert_eq!(
        &changed[ps2..],
        &seed[ps..],
        "payload must be preserved verbatim"
    );
    assert_eq!(locate_packed_nonce_bin(&[0x91]), None, "truncated header");
    assert_eq!(locate_packed_nonce_bin(&[]), None, "empty frame");
}

/// Fixed-seed random corpus: 4 deterministic pseudo-random NONCES (max
/// producer payload seed 32 bytes) wrapped in the REAL producer shape —
/// each is a valid-shape accepted frame and MUST be answered by a
/// signed `ResumeProofOkWire` over the exact decoded nonce, under its
/// own per-case watchdog with the ≤128-byte input hex in the label.
#[test]
fn random_nonce_corpus_accepted_with_signed_proof_ok() {
    let cores = Arc::new(FixtureCores::open());
    let frames = random_frames(32, 4, 0x5EED_C0DE_BEEF_0001);
    for (i, nonce) in frames.into_iter().enumerate() {
        // Expected verdict derived from the GENERATED nonce bytes BEFORE
        // the nonce is moved into the producer DTO — never by decoding
        // the frame under test with the same decoder.
        assert_eq!(nonce.len(), 32, "corpus nonce length");
        let mut expected = [0u8; 32];
        expected.copy_from_slice(&nonce);
        // Producer bytes ONLY: the crate's own packed ResumeProofInit
        // encoder wraps the corpus nonce — no hand-typed wire bytes.
        let frame = rmp_serde::to_vec(&ResumeProofInit {
            client_nonce: nonce,
        })
        .expect("encode ResumeProofInit corpus frame");
        let case = format!("resume_proof random corpus #{i}");
        proof_frame_case(&cores, frame, Some(expected), case);
    }
}

/// Declared top-level array-count mutations of the packed producer
/// `ResumeProofInit` seed: 0 (no elements) and 2 (one MORE than the one
/// element the body carries). Both are typed refusals, positively
/// verified from the PINNED decoder source (rmp-serde 1.3.1,
/// `src/decode.rs`, the `FixArray/Array16/Array32` arm used by
/// `deserialize_struct` → `any_inner`): after `visitor.visit_seq`, the
/// decoder matches on `seq.left` and returns
/// `Err(Error::LengthMismatch(len - excess))` for every unconsumed
/// element, and a zero-element array fails the derived visitor with an
/// invalid-length error. The decoder therefore never permissively
/// ignores an over-count element — no red oracle is kept for this file;
/// the branch under test is `handshake.rs:797`
/// (`if let Ok(proof_init) = rmp_serde::from_slice::<wire::ResumeProofInit>`).
/// The exact producer count (1) is EXCLUDED from the mutated corpus: its
/// rewrite is byte-identical, and the unchanged producer frame itself is
/// dispatched as the accepted control through `proof_frame_case` with
/// `Some(seed nonce)` as the caller-supplied expected verdict.
///
/// Cases: 0 (no elements), 2 (one MORE than the one element the body
/// carries), 15 (fixarray maximum), 16 and 65 536 (the fixarray→array16
/// and array16→array32 width-transition boundaries), 65 535 (array16
/// maximum) and u32::MAX (array32 maximum).
#[test]
fn declared_array_counts_refused_by_packed_decoder() {
    let cores = Arc::new(FixtureCores::open());
    // Deterministic nonce generated INDEPENDENTLY of the decoder under
    // test, with the same fixture PRNG seeding the producer frame.
    let mut rng = XorShift::new(0xC0_FFEE_BEEF);
    let seed_nonce_vec: Vec<u8> = (0..32).map(|_| rng.next_byte()).collect();
    let seed_nonce: [u8; 32] = {
        let mut nonce = [0u8; 32];
        nonce.copy_from_slice(&seed_nonce_vec);
        nonce
    };
    // Producer bytes ONLY: the crate's own packed ResumeProofInit
    // encoder wraps the independently generated nonce.
    let seed = rmp_serde::to_vec(&ResumeProofInit {
        client_nonce: seed_nonce_vec,
    })
    .expect("encode ResumeProofInit producer seed");
    let (marker, count, width) =
        read_array_header(&seed).expect("producer packed seed has an array header");
    assert_eq!(marker, 0x91, "producer ResumeProofInit is fixarray(1)");
    assert_eq!(count, 1, "producer declares exactly one element");
    assert_eq!(width, 1, "producer header is the 1-byte fixarray form");
    // Byte-identity control: the actual count rewrites no byte.
    let same = rewrite_array_count(&seed, 1).expect("same-count rewrite");
    assert_eq!(same, seed, "same-count rewrite must be byte-identical");
    // Valid dispatch control: the UNCHANGED count=1 producer frame is the
    // accepted case, driven through `proof_frame_case` with the
    // independently generated seed nonce (never derived by decoding a
    // frame with the decoder under test) as the caller-supplied expected
    // verdict.
    proof_frame_case(
        &cores,
        seed.clone(),
        Some(seed_nonce),
        "resume_proof array count=1 (unchanged producer control)".to_owned(),
    );
    let counts: [usize; 7] = [
        0,
        2,
        15,
        16,
        65_535,
        65_536,
        usize::try_from(u32::MAX).expect("u32::MAX fits usize"),
    ];
    for count in counts {
        let frame = rewrite_array_count(&seed, count)
            .unwrap_or_else(|| panic!("array-count rewrite failed for count={count}"));
        assert_ne!(frame, seed, "count={count} rewrite changed no byte");
        let case = format!("resume_proof array count={count}");
        proof_frame_case(&cores, frame, None, case);
    }
}

/// Declared `client_nonce` bin lengths rewritten by parsing the REAL
/// producer header: 0, 1, 33 (one above the accepted 32), 2^24, 2^31
/// and u32::MAX with fewer bytes available. The 32 same-length rewrite
/// is intentionally EXCLUDED from the mutated corpus (byte-identical);
/// the accepted control for this test is the UNMODIFIED 32-byte producer
/// seed (nonce `[7; 32]`), dispatched through `proof_frame_case` with
/// the caller-supplied `Some([7; 32])`. Every mutated length must be a
/// SILENT refusal (`None`) — the production gate (`handshake.rs:798`,
/// `client_nonce.len() != 32`) or the borrowed-reader EOF check refuses
/// without any response — under its own watchdog with the input hex in
/// the label. Bounded by `MAX_PRE_AUTH_FRAME` (4 KiB,
/// `shamir-connect/src/common/model/types.rs:109`) at the transport
/// reader BEFORE serde; no allocator oracle is claimed.
#[test]
fn inflated_nonce_lengths_silently_refused() {
    let cores = Arc::new(FixtureCores::open());
    let seed = proof_seed(0xB0B_C0FFEE);
    // Accepted dispatch control for THIS test (there was none): the
    // UNMODIFIED 32-byte producer seed with nonce `[7; 32]`, expected
    // Some([7; 32]) — derived from the producer nonce, never by decoding
    // a mutated frame with the decoder under test.
    let control_frame = rmp_serde::to_vec(&ResumeProofInit {
        client_nonce: vec![7u8; 32],
    })
    .expect("encode ResumeProofInit control seed");
    proof_frame_case(
        &cores,
        control_frame,
        Some([7u8; 32]),
        "resume_proof inflated lengths control (unmodified 32-byte producer seed)".to_owned(),
    );
    let lengths: [u64; 6] = [0, 1, 33, 1 << 24, 1 << 31, u64::from(u32::MAX)];
    for &len in lengths.iter() {
        let frame = inflate_packed_nonce_len(&seed, len)
            .unwrap_or_else(|| panic!("packed nonce bin header not found"));
        // Every mutated frame must stay far below the transport pre-auth
        // ceiling (`MAX_PRE_AUTH_FRAME`, 4 KiB).
        assert!(frame.len() < 4 * 1024, "case frame exceeds the 4 KiB cap");
        let case = format!("resume_proof inflated nonce len={len}");
        // Every changed declared length is a caller-supplied SILENT
        // refusal.
        proof_frame_case(&cores, frame, None, case);
    }
}
