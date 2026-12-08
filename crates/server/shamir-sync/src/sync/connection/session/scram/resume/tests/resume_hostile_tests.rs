//! Hostile-input tests for the private `run_resume` consumer (row 79),
//! called directly from its own module subtree with typed
//! `HandshakeError` outcomes over the genuine in-memory duplex framer.
//!
//! Corpus seeds are CANONICAL PRODUCER-ENCODED OUTER FRAMES: the crate's
//! own `ResumeInit` DTO is encoded by `rmp_serde::to_vec_named`
//! (via [`resume_init_seed`]) carrying a test-only DETERMINISTIC OPAQUE
//! TICKET — fixed-seed xorshift64* bytes, never OS randomness — so the
//! mutation/prefix/length/nesting/random corpora are fully reproducible.
//! Those opaque bytes are not a valid ticket: `run_resume`'s
//! ticket-authentication predicate rejects them as the typed
//! `BadProof { backoff_ms: 0 }` refusal, which is the intended hostile
//! baseline for every corpus case. The valid-resume positive control is
//! the ONLY test using a production-issuer ticket
//! (`issue_initial_ticket` via [`fresh_ticket`]).
//!
//! Valid control: a ticket produced by `issue_initial_ticket` with the
//! fixture resume config is accepted on the SAME context that just
//! refused a mutated frame, proving the refusal left a usable session
//! state and did not poison the fast path. Accepted mutations must decode
//! to a value that differs from the seed; because the corpus ticket is
//! opaque, every decodable valid-shape mutation is expected as the typed
//! `BadProof { backoff_ms: 0 }` refusal, and any `Ok` acceptance (e.g. a
//! nonce mutation on an authenticated ticket) must write a well-formed
//! `ResumeOkWire` that is stable under re-encoding.
//!
//! Production-issuer tickets (`issue_initial_ticket` via [`fresh_ticket`])
//! appear ONLY in tests that require a genuinely valid ticket: the valid
//! positive control, the state/replay negative control (ONE ticket, ONE
//! context: parse refusal → accepted consumption → replay refusal), and
//! the EOF mid-exchange case.

use std::sync::Arc;

use shamir_connect::common::time::UnixNanos;
use shamir_connect::common::types::limits::MAX_PRE_AUTH_FRAME;
use shamir_connect::common::types::BindingMode;
use shamir_connect::server::resume::issue_initial_ticket;

use crate::connection::wire::ResumeOkWire;
use crate::connection::ConnectionContext;

use super::super::run_resume;
use super::super::HandshakeError;
use super::dispatch_fixture::{
    append_unknown_map_field, duplex, fixture_subnet, hex_head, inflate_bin_declared_len,
    nesting_bomb, proper_prefixes, random_frames, read_map_header, replacement_triples,
    resume_init_decoded, resume_init_seed, rewrite_map_count, with_watchdog, FixtureCores,
    XorShift, FIXTURE_BINDING, FIXTURE_EXPORTER, TICKET_KEY,
};

/// Hour in nanoseconds (matches the production ticket TTL constant).
const HOUR_NS: u64 = 3_600_000_000_000;

/// Produce a fresh, currently-valid resumption ticket for `alice` with
/// the fixture keys (crate producer, same call the handshake uses). Used
/// ONLY where a genuinely valid ticket is required: the valid-resume
/// positive control, the post-refusal control, and the EOF mid-exchange
/// case that must reach the `ResumeOkWire` write. The hostile corpora
/// use [`hostile_seed`] instead, so their bytes are reproducible.
fn fresh_ticket(cores: &Arc<FixtureCores>) -> Vec<u8> {
    let now = UnixNanos::try_now().expect("clock").as_u64();
    let (ticket, _expires_at) = issue_initial_ticket(
        &TICKET_KEY,
        cores.user_id,
        "alice".to_owned(),
        shamir_connect::common::types::TransportKind::Tcp.as_u8(),
        FIXTURE_BINDING.as_u8(),
        FIXTURE_EXPORTER,
        cores.identity.current_version(),
        now,
        24 * HOUR_NS,
    )
    .expect("issue fixture ticket");
    ticket
}

/// Length of the deterministic opaque corpus ticket (same magnitude as a
/// production ticket wire body).
const OPAQUE_TICKET_LEN: usize = 96;

/// Canonical producer-encoded `ResumeInit` outer frame carrying a
/// test-only DETERMINISTIC OPAQUE ticket: fixed-seed xorshift64* bytes
/// (no OS randomness), encoded by the crate's own DTO encoder
/// [`resume_init_seed`]. The bytes are ciphertext-opaque to `run_resume`,
/// so every corpus case built from this seed is classified as typed
/// `BadProof { backoff_ms: 0 }` on the ticket path. Only the valid-resume
/// positive control uses the production issuer ([`fresh_ticket`]).
fn hostile_seed() -> Vec<u8> {
    let mut rng = XorShift::new(0x5EED_1D5C_0FFE_E0DD);
    let ticket: Vec<u8> = (0..OPAQUE_TICKET_LEN).map(|_| rng.next_byte()).collect();
    resume_init_seed(ticket)
}

/// Run `run_resume` once over a fresh duplex, passing `frame` directly
/// as the already-read first frame (as `handle_connection` does); the
/// peer collects every frame written. `ctx` is the caller's EXISTING
/// `ConnectionContext` — every corpus in a test reuses ONE context (the
/// same session store wiring, counters and resume config instance), so
/// state assertions observe cumulative effects of that test only.
/// Returns the typed outcome and the frames written.
async fn run_one(
    ctx: &Arc<ConnectionContext>,
    frame: Vec<u8>,
    close_after: bool,
) -> (Result<[u8; 32], HandshakeError>, Vec<Vec<u8>>) {
    let (mut framer, mut peer) = duplex();
    if close_after {
        peer.close_inbound();
    }
    let mut write_scratch = Vec::new();
    let outcome = run_resume(
        ctx.as_ref(),
        &frame,
        &mut framer,
        &mut write_scratch,
        fixture_subnet(),
        FIXTURE_EXPORTER,
    )
    .await;
    let mut written = Vec::new();
    while let Ok(bytes) = peer.try_recv_frame() {
        written.push(bytes);
    }
    (outcome, written)
}

/// Run ONE `run_resume` refusal case under its own watchdog worker: the
/// case runtime is created inside the closure, the refusal is performed,
/// and the exact `HandshakeError` variant/state are asserted. The session
/// baseline is captured INSIDE the worker immediately before the refusal
/// attempt, because an earlier accepted mutation in the same test may
/// already have published a session; the assertion is that the count is
/// unchanged by the refusal (prefix cases naturally observe baseline 0,
/// their store still being empty). The case label must already embed the
/// offset/byte (when relevant) and the ≤128-byte input hex, because the
/// watchdog expiry panic carries it.
fn run_refusal_on_watchdog(
    cores: &Arc<FixtureCores>,
    ctx: &Arc<ConnectionContext>,
    frame: Vec<u8>,
    expected: RefusalKind,
    case: String,
) {
    let input = hex_head(&frame);
    let cores_ref = Arc::clone(cores);
    let ctx_ref = Arc::clone(ctx);
    with_watchdog(case.clone(), move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("case runtime");
        let baseline_sessions = cores_ref.session_store.len();
        let (outcome, written) = runtime.block_on(run_one(&ctx_ref, frame, false));
        assert_refusal_state(
            &cores_ref,
            outcome,
            &written,
            expected,
            baseline_sessions,
            &case,
            &input,
        );
    });
}

/// Typed refusal variants distinguishable in `run_resume` outcomes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RefusalKind {
    /// Frame does not decode or violates a shape predicate.
    Decode,
    /// Wire binding-mode byte outside the protocol enum.
    Policy,
    /// Ticket authentication (AES-GCM/AAD) failure.
    BadProof,
}

fn assert_refusal_state(
    cores: &Arc<FixtureCores>,
    outcome: Result<[u8; 32], HandshakeError>,
    written: &[Vec<u8>],
    expected: RefusalKind,
    baseline_sessions: usize,
    case: &str,
    input_hex: &str,
) {
    match (expected, outcome) {
        (RefusalKind::Decode, Err(HandshakeError::Decode)) => {}
        (RefusalKind::Policy, Err(HandshakeError::Policy)) => {}
        (RefusalKind::BadProof, Err(HandshakeError::BadProof { backoff_ms: 0 })) => {}
        (expected, other) => {
            panic!("{case}: expected {expected:?} refusal, got {other:?}; input={input_hex}")
        }
    }
    assert!(
        written.is_empty(),
        "{case}: refusal wrote {} frames; first hex={}",
        written.len(),
        written.first().map(|f| hex_head(f)).unwrap_or_default()
    );
    assert!(
        !cores
            .appender
            .event_names()
            .contains(&"auth_success".to_owned()),
        "{case}: refusal left an auth_success audit entry; input={input_hex}"
    );
    assert_eq!(
        cores.session_store.len(),
        baseline_sessions,
        "{case}: refusal changed the session count (baseline {baseline_sessions}); input={input_hex}"
    );
}

/// Valid control: producer ticket + producer frame -> `Ok` and a
/// `ResumeOkWire` that is stable under re-encoding.
#[test]
fn control_valid_resume_accepts() {
    let cores = Arc::new(FixtureCores::open());
    let ctx = cores.connection();
    let seed = resume_init_seed(fresh_ticket(&cores));
    let input = hex_head(&seed);
    let ctx_ref = Arc::clone(&ctx);
    let frame = seed.clone();
    let (outcome, written) = with_watchdog(format!("resume control; input={input}"), move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("case runtime");
        runtime.block_on(run_one(&ctx_ref, frame, false))
    });
    let sid = outcome
        .ok()
        .unwrap_or_else(|| panic!("resume control was refused; input={input}"));
    assert_eq!(
        cores.session_store.len(),
        1,
        "accepted control must publish exactly one session"
    );
    assert_resume_ok_stable(&cores, sid, &written, "resume control", 1);
}

/// Shared acceptance oracle: exactly one frame written, its sid matches
/// the returned sid, and the decoded `ResumeOkWire` is stable under
/// re-encode -> decode -> re-encode (the same assertion as the valid
/// control). `expected_sessions` is the exact post-acceptance session
/// store size (the store starts empty in the control; the hostile
/// replacement loop passes its pre-run size plus one).
fn assert_resume_ok_stable(
    cores: &Arc<FixtureCores>,
    sid: [u8; 32],
    written: &[Vec<u8>],
    case: &str,
    expected_sessions: usize,
) {
    assert_eq!(
        written.len(),
        1,
        "{case}: accepted resume must write one frame"
    );
    let ok: ResumeOkWire = rmp_serde::from_slice(&written[0])
        .unwrap_or_else(|e| panic!("{case}: resume ok frame does not decode: {e}"));
    assert_eq!(
        ok.session_id,
        sid.to_vec(),
        "{case}: ResumeOkWire sid mismatch"
    );
    let re_encoded = rmp_serde::to_vec_named(&ok)
        .unwrap_or_else(|e| panic!("{case}: re-encode ResumeOkWire failed: {e}"));
    let re_decoded: ResumeOkWire = rmp_serde::from_slice(&re_encoded)
        .unwrap_or_else(|e| panic!("{case}: re-encoded ResumeOkWire does not decode: {e}"));
    let re_encoded_second = rmp_serde::to_vec_named(&re_decoded)
        .unwrap_or_else(|e| panic!("{case}: second encode failed: {e}"));
    assert_eq!(
        re_encoded_second, re_encoded,
        "{case}: ResumeOkWire re-encoding is not stable"
    );
    assert_eq!(
        cores.session_store.len(),
        expected_sessions,
        "{case}: accepted resume must publish exactly one session"
    );
}

/// Empty prefix and every proper prefix: typed refusal, no frames, and
/// the SAME context still accepts a fresh valid ticket afterwards.
#[test]
fn prefixes_refuse_and_state_survives() {
    let cores = Arc::new(FixtureCores::open());
    // ONE context for every refusal and the follow-up control.
    let ctx = cores.connection();
    let seed = hostile_seed();
    for (cut, frame) in proper_prefixes(&seed).into_iter().enumerate() {
        let input = hex_head(&frame);
        let case = format!("resume prefix cut={cut}; input={input}");
        run_refusal_on_watchdog(&cores, &ctx, frame, RefusalKind::Decode, case);
    }
    let control_seed = resume_init_seed(fresh_ticket(&cores));
    let input = hex_head(&control_seed);
    let ctx_ref = Arc::clone(&ctx);
    let (control, control_written) = with_watchdog(
        format!("resume post-refusal control; input={input}"),
        move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("case runtime");
            runtime.block_on(run_one(&ctx_ref, control_seed, false))
        },
    );
    assert!(
        control.is_ok() && control_written.len() == 1,
        "valid resume after refusals failed: harness or state poisoning"
    );
    assert_eq!(
        cores.session_store.len(),
        1,
        "post-refusal control must publish exactly one session"
    );
}

/// Single-byte replacements on the deterministic-opaque-ticket corpus
/// seed, classified by the production predicates from the actual decoded
/// field changes: decode failure -> typed `Decode`; invalid binding byte
/// -> typed `Policy`; nonce length != 32 -> typed `Decode`; and every
/// decodable valid-shape frame -> typed `BadProof { backoff_ms: 0 }`
/// (the corpus ticket is opaque bytes, so the ticket-authentication
/// predicate rejects it — including nonce-only changes, which leave the
/// ticket bytes unchanged). If any mutation is nevertheless accepted
/// (`Ok`, the exhaustive match arm), it must write a stable, well-formed
/// `ResumeOkWire` publishing exactly one session ABOVE the captured
/// baseline. A decode equal to the seed after a real byte change is a
/// finding.
///
/// All decoder-oracle parsing of the mutated bytes (decode,
/// re-encode stability, differs-from-seed) happens INSIDE the same
/// per-case 32 MiB watchdog worker as the dispatch itself — no
/// synchronous decode of mutated bytes runs outside the worker. The
/// session baseline is captured inside the worker immediately before the
/// dispatch attempt: refusals must leave the count unchanged and any
/// accepted outcome must publish exactly baseline + 1 session (an
/// earlier valid nonce-only mutation in the loop may already have
/// published one, so an `is_empty` assertion here would be wrong).
#[test]
fn replacement_matrix_typed_refusal_or_differs() {
    let cores = Arc::new(FixtureCores::open());
    // ONE context for every matrix case.
    let ctx = cores.connection();
    let seed = hostile_seed();
    let seed_value = resume_init_decoded(&seed).expect("seed decodes");
    // Owned field snapshot of the seed (ResumeInit is not Clone; the
    // snapshot is cheap byte copying, done before the worker).
    let seed_snapshot = (
        seed_value.ticket.clone(),
        seed_value.client_nonce.clone(),
        seed_value.binding_mode,
    );
    for (offset, byte, frame) in replacement_triples(&seed) {
        let input = hex_head(&frame);
        let case = format!("resume replace offset={offset} byte={byte:#04X}; input={input}");
        let (seed_ticket, seed_nonce, seed_binding) = seed_snapshot.clone();
        let cores_ref = Arc::clone(&cores);
        let ctx_ref = Arc::clone(&ctx);
        let case_label = case.clone();
        with_watchdog(case_label, move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("case runtime");
            runtime.block_on(async {
                // Decoder-oracle classification INSIDE the same
                // watchdog worker as the dispatch.
                let Some(value) = resume_init_decoded(&frame) else {
                    let baseline_sessions = cores_ref.session_store.len();
                    let (outcome, written) = run_one(&ctx_ref, frame, false).await;
                    assert_refusal_state(
                        &cores_ref,
                        outcome,
                        &written,
                        RefusalKind::Decode,
                        baseline_sessions,
                        &case,
                        &input,
                    );
                    return;
                };
                // Accepted parse: decode -> producer encode -> decode must
                // preserve the value before dispatch (sync checks, inside
                // the same watchdog worker).
                let re = rmp_serde::to_vec_named(&value)
                    .unwrap_or_else(|e| panic!("{case}: re-encode ResumeInit failed: {e}"));
                let stable = resume_init_decoded(&re)
                    .unwrap_or_else(|| panic!("{case}: re-encoded ResumeInit does not decode"));
                assert_eq!(
                    stable.ticket, value.ticket,
                    "{case}: re-encode changed the ticket"
                );
                assert_eq!(
                    stable.client_nonce, value.client_nonce,
                    "{case}: re-encode changed the client nonce"
                );
                assert_eq!(
                    stable.binding_mode, value.binding_mode,
                    "{case}: re-encode changed the binding mode"
                );
                let differs = value.ticket != seed_ticket
                    || value.client_nonce != seed_nonce
                    || value.binding_mode != seed_binding;
                assert!(
                    differs,
                    "{case}: accepted decode equals the seed value (ignored byte)"
                );
                let expected = if value.ticket != seed_ticket {
                    RefusalKind::BadProof
                } else if BindingMode::from_u8(value.binding_mode).is_err() {
                    RefusalKind::Policy
                } else if value.client_nonce.len() != 32 {
                    RefusalKind::Decode
                } else {
                    // Nonce bytes changed, ticket bytes unchanged: the
                    // outcome is exhausted to `Ok` or the typed ticket
                    // refusal (the opaque corpus ticket cannot
                    // authenticate, so `BadProof` is the expected
                    // branch; any `Ok` acceptance gets the full
                    // ResumeOkWire stability oracle).
                    let baseline_sessions = cores_ref.session_store.len();
                    let (outcome, written) = run_one(&ctx_ref, frame, false).await;
                    match outcome {
                        Ok(sid) => {
                            assert_resume_ok_stable(
                                &cores_ref,
                                sid,
                                &written,
                                &case,
                                baseline_sessions + 1,
                            );
                        }
                        Err(HandshakeError::BadProof { backoff_ms: 0 }) => {
                            assert!(
                                written.is_empty(),
                                "{case}: BadProof refusal wrote frames"
                            );
                            assert_eq!(
                                cores_ref.session_store.len(),
                                baseline_sessions,
                                "{case}: accepted-nonce BadProof refusal changed the session count (baseline {baseline_sessions})"
                            );
                        }
                        other => panic!("{case}: nonce mutation gave {other:?}"),
                    }
                    return;
                };
                // Typed refusal branch: capture the session baseline
                // immediately before the refusal attempt and assert the
                // count is unchanged after the outcome.
                let baseline_sessions = cores_ref.session_store.len();
                let (outcome, written) = run_one(&ctx_ref, frame, false).await;
                assert_refusal_state(
                    &cores_ref,
                    outcome,
                    &written,
                    expected,
                    baseline_sessions,
                    &case,
                    &input,
                );
            });
        });
    }
}

/// Declared ticket lengths rewritten by parsing the real bin header:
/// 0, 1, one above the seed length, 2^24, 2^31, u32::MAX with fewer bytes
/// available — refused before any consumption. The identical same-length
/// rewrite is excluded (it changes no byte and stays valid). No
/// requested-byte allocator oracle is claimed and none is installed:
/// `MAX_PRE_AUTH_FRAME` (4 KiB, `types.rs:109-113`; read sites
/// `handshake.rs:773,806`, proof read `handshake.rs:297`) caps the frame
/// at the transport reader BEFORE serde, and the `rmp_serde::from_slice`
/// borrowed reader (`ReadRefReader::read_slice`, rmp-serde 1.3.1
/// `decode.rs:1105-1113`) checks the declared length against the
/// remaining buffer BEFORE splitting, so over-long bin lengths are
/// refused without allocating. Refusal completion is asserted under the
/// 2 s watchdog. No `#[global_allocator]` exists in this crate
/// (verified).
#[test]
fn inflated_ticket_lengths_refused() {
    let cores = Arc::new(FixtureCores::open());
    // ONE context for every length case.
    let ctx = cores.connection();
    let seed = hostile_seed();
    let ticket_len = resume_init_decoded(&seed)
        .expect("seed decodes")
        .ticket
        .len();
    let lengths: [u64; 6] = [
        0,
        1,
        u64::try_from(ticket_len).expect("ticket len") + 1,
        1 << 24,
        1 << 31,
        u64::from(u32::MAX),
    ];
    for &len in lengths.iter() {
        let frame = inflate_bin_declared_len(&seed, "ticket", len)
            .unwrap_or_else(|| panic!("ticket bin header not found in seed"));
        let input = hex_head(&frame);
        let case = format!("resume inflated ticket len={len}; input={input}");
        run_refusal_on_watchdog(&cores, &ctx, frame, RefusalKind::Decode, case);
    }
}

/// Map nesting bomb: the producer `ResumeInit` seed with ONE unknown map
/// field appended whose value is a nested-array sequence. The depth is
/// DERIVED from the actual `MAX_PRE_AUTH_FRAME` transport cap (4 KiB,
/// `types.rs:109`; read sites `handshake.rs:773,806`), the producer seed
/// length, the encoded unknown-key length and the leaf byte — sized to
/// stay strictly UNDER the cap so the case genuinely exercises the
/// DECODER (not the transport reader): `ResumeInit` has no
/// `deny_unknown_fields`, so serde's derived visitor deserializes the
/// unknown value as `IgnoredAny` — the parser genuinely recurses into the
/// nested arrays — and rmp-serde's `depth_count!` recursion-depth guard
/// (1.3.1, `decode.rs:51-63`, default 1024) refuses with
/// `DepthLimitExceeded`. This direct `run_resume` test therefore remains
/// ACTUAL ignored-value recursion evidence; the out-of-cap 10 000-depth
/// AuthInit variant in `dispatch_hostile_tests.rs` only proves the
/// transport cap.
/// Same ONE-context-per-test rule: the bomb runs on its own context and
/// the refusal must leave that context's session and counter stores
/// untouched (asserted by [`assert_refusal_state`] via the cores).
#[test]
fn nesting_bomb_refused() {
    let cores = Arc::new(FixtureCores::open());
    let ctx = cores.connection();
    let seed = hostile_seed();
    let key_len = rmp_serde::to_vec_named(&"zz").expect("encode key").len();
    // Frame layout: producer seed (fixmap count byte 3->4 at the SAME
    // 1-byte width) + key bytes + depth fixarray markers + 1 leaf byte.
    // Largest depth that keeps the whole frame strictly below the cap,
    // computed from the ACTUAL constant (never a guessed value).
    let depth = MAX_PRE_AUTH_FRAME - 1 - (seed.len() + key_len + 1);
    assert!(
        depth > 1024,
        "derived in-cap depth {depth} must exceed the rmp-serde default guard (1024)"
    );
    let frame = append_unknown_map_field(&seed, "zz", &nesting_bomb(depth))
        .expect("producer ResumeInit seed has a top-level map header");
    assert!(
        frame.len() < MAX_PRE_AUTH_FRAME,
        "in-cap bomb frame ({} bytes) must be strictly below MAX_PRE_AUTH_FRAME \
         ({MAX_PRE_AUTH_FRAME}) or the refusal would be the transport cap, not the decoder",
        frame.len()
    );
    let input = hex_head(&frame);
    run_refusal_on_watchdog(
        &cores,
        &ctx,
        frame,
        RefusalKind::Decode,
        format!("resume in-cap map nesting bomb depth={depth}; input={input}"),
    );
    assert!(
        cores.counters.is_empty(),
        "map nesting bomb refusal advanced the consumed-counter store"
    );
}

/// Shallow unknown-field control: starting from [`hostile_seed`], one
/// unknown map field appended whose value is a SHALLOW (depth-1)
/// rmp-serde-encoded nested array. The `ResumeInit` decoder must accept
/// and ignore the shallow unknown value, so the outcome is the typed
/// `BadProof { backoff_ms: 0 }` on the opaque corpus ticket — NOT the
/// `Decode` refusal the deep nesting bomb gets — with no frames written
/// and no session/counter mutation on the SAME context. This is the
/// control proving the bomb's `Decode` refusal is evidence for the
/// recursion-depth guard rather than blanket rejection of unknown map
/// fields.
#[test]
fn shallow_unknown_map_field_is_badproof_not_decode() {
    let cores = Arc::new(FixtureCores::open());
    let ctx = cores.connection();
    let seed = hostile_seed();
    let shallow_array =
        rmp_serde::to_vec_named(&vec![1u8, 2u8, 3u8]).expect("encode shallow nested array");
    let frame = append_unknown_map_field(&seed, "zz", &shallow_array)
        .expect("producer ResumeInit seed has a top-level map header");
    let input = hex_head(&frame);
    run_refusal_on_watchdog(
        &cores,
        &ctx,
        frame,
        RefusalKind::BadProof,
        format!("resume shallow unknown map field; input={input}"),
    );
    assert!(
        cores.counters.is_empty(),
        "shallow unknown-field refusal advanced the consumed-counter store"
    );
}

/// Pseudo-random byte strings: the expected typed refusal is derived
/// INSIDE the watchdog from the frame's actual decode shape — parser or
/// shape failure => `Decode`; invalid binding byte => `Policy`; any
/// valid-shape frame (including nonce-only shape-valid bytes) fails the
/// opaque-ticket verifier => `BadProof { backoff_ms: 0 }`. Arbitrary
/// random bytes can validly parse before the ticket verifier refuses, so
/// a blanket `Decode` expectation would be wrong. No frames and no
/// session-count change are still asserted for every outcome.
#[test]
fn random_frames_refused() {
    let cores = Arc::new(FixtureCores::open());
    // ONE context for every random case.
    let ctx = cores.connection();
    let seed_len = hostile_seed().len();
    let frames = random_frames(seed_len, 8, 0xDEAD_BEEF_CAFE_F00D);
    for (i, frame) in frames.into_iter().enumerate() {
        let input = hex_head(&frame);
        let case = format!("resume random #{i}; input={input}");
        let cores_ref = Arc::clone(&cores);
        let ctx_ref = Arc::clone(&ctx);
        let case_label = case.clone();
        with_watchdog(case_label, move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("case runtime");
            runtime.block_on(async {
                // Decode-shape classification INSIDE the same watchdog
                // worker as the dispatch.
                let expected = match resume_init_decoded(&frame) {
                    None => RefusalKind::Decode,
                    Some(value) => {
                        if BindingMode::from_u8(value.binding_mode).is_err() {
                            RefusalKind::Policy
                        } else if value.client_nonce.len() != 32 {
                            RefusalKind::Decode
                        } else {
                            // Valid shape: the opaque random ticket
                            // bytes cannot authenticate.
                            RefusalKind::BadProof
                        }
                    }
                };
                let baseline_sessions = cores_ref.session_store.len();
                let (outcome, written) = run_one(&ctx_ref, frame, false).await;
                assert_refusal_state(
                    &cores_ref,
                    outcome,
                    &written,
                    expected,
                    baseline_sessions,
                    &case,
                    &input,
                );
            });
        });
    }
}

/// EOF mid-exchange (peer reader gone): the write of `ResumeOkWire` must
/// surface as the typed `HandshakeError::Io`, not a panic. Because
/// `process_resume` (`resume.rs:303-506`) advances the consumed counter
/// (`try_advance`, resume.rs:457-468) and admits the session
/// (resume.rs:489) BEFORE `run_resume` encodes and writes the response
/// (`resume.rs:103-116`), the failure MUST leave exactly ONE session and
/// a non-empty consumed-counter store — the successful process happened;
/// only the write failed.
#[test]
fn eof_mid_exchange_is_typed_io() {
    let cores = Arc::new(FixtureCores::open());
    // A REAL production-issued ticket (the counter advance needs a ticket
    // that authenticates).
    let frame = resume_init_seed(fresh_ticket(&cores));
    let input = hex_head(&frame);
    let ctx = cores.connection();
    let ctx_ref = Arc::clone(&ctx);
    let outcome = with_watchdog(
        format!("resume eof mid-exchange; input={input}"),
        move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("case runtime");
            runtime.block_on(async {
                // Drop the peer half so the outbound receiver is gone and
                // the ResumeOkWire write fails mid-exchange.
                let (mut framer, peer) = duplex();
                drop(peer);
                let mut write_scratch = Vec::new();
                run_resume(
                    ctx_ref.as_ref(),
                    &frame,
                    &mut framer,
                    &mut write_scratch,
                    fixture_subnet(),
                    FIXTURE_EXPORTER,
                )
                .await
            })
        },
    );
    match outcome {
        Err(HandshakeError::Io) => {}
        other => panic!("resume eof: expected HandshakeError::Io, got {other:?}"),
    }
    // State preserved past the failed write: admission preceded it.
    assert_eq!(
        cores.session_store.len(),
        1,
        "resume eof: session admission must precede the failed ResumeOkWire write"
    );
    assert!(
        !cores.counters.is_empty() && cores.counters.len() == 1,
        "resume eof: consumed counter must reflect the successful process_resume (len {}, is_empty {})",
        cores.counters.len(),
        cores.counters.is_empty()
    );
}

// -------------------------------------------------------------------------
// Declared MAP-COUNT mutations — actual `ResumeInit` consumer via
// `run_resume` (three map entries: ticket, client_nonce, binding_mode).
// -------------------------------------------------------------------------

/// Locator control for the top-level map header of the `ResumeInit`
/// seed: the producer `rmp_serde::to_vec_named` frame starts with the
/// fixmap marker 0x83 (3 entries), a same-count rewrite is byte-
/// identical (explicitly EXCLUDED from the hostile corpus as the
/// byte-identity control) and a +1 rewrite changes exactly the count
/// byte while keeping every body byte. This proves the rewritten bytes
/// ARE the producer header the decoder reads — the map entry count, not
/// the ticket alias/bin count mutated by `inflate_bin_declared_len`.
#[test]
fn map_count_locator_control_resume_init() {
    let seed = hostile_seed();
    let (marker, count, width) =
        read_map_header(&seed).unwrap_or_else(|| panic!("producer seed has no map header"));
    assert_eq!(
        marker, 0x83,
        "producer ResumeInit seed must start with fixmap3"
    );
    assert_eq!(count, 3, "ResumeInit declares 3 map entries");
    assert_eq!(width, 1, "producer header is the 1-byte fixmap form");
    let same = rewrite_map_count(&seed, 3).expect("same-count rewrite");
    assert_eq!(same, seed, "same-count rewrite must be byte-identical");
    let plus_one = rewrite_map_count(&seed, 4).expect("+1 rewrite");
    assert_eq!(
        &plus_one[..2],
        &[0x84, seed[1]],
        "+1 rewrite must change exactly the count byte"
    );
    assert_eq!(
        &plus_one[2..],
        &seed[2..],
        "+1 rewrite must keep every body byte"
    );
}

/// Map-count mutations (0, 1, 4, 15, map16/map32 maxima) omit required
/// entries and must refuse without state changes; count 3 is the control.
#[test]
fn resume_init_map_count_mutations_refused() {
    let cores = Arc::new(FixtureCores::open());
    // ONE context for every count case.
    let ctx = cores.connection();
    let seed = hostile_seed();
    let map32_max = usize::try_from(u32::MAX).expect("u32::MAX fits usize");
    let counts: [usize; 6] = [0, 1, 4, 15, 65_535, map32_max];
    for &count in counts.iter() {
        let frame = rewrite_map_count(&seed, count)
            .unwrap_or_else(|| panic!("map-count rewrite failed for count={count}"));
        assert_ne!(frame, seed, "count={count} rewrite changed no byte");
        let case = format!("resume map count={count}");
        run_refusal_on_watchdog(&cores, &ctx, frame, RefusalKind::Decode, case);
    }
    // Declared-count refusals must not have advanced any consumed
    // counter: the parser refuses before `process_resume` runs.
    assert!(
        cores.counters.is_empty(),
        "map-count refusals advanced the consumed-counter store"
    );
}

/// State/replay negative control over ONE context and ONE
/// producer-issued ticket: (1) a truncated outer `ResumeInit` (midpoint
/// prefix) whose parser refuses BEFORE `process_resume` counter
/// advancement yields the typed `Decode` refusal and leaves BOTH the
/// session store and the consumed-counter store untouched; (2) a
/// COMPLETE-BODY malformed map built by `rewrite_map_count(&seed, 4)`
/// from the REAL producer `ResumeInit` header of that SAME seed (same
/// context, same production-issued ticket — the header rewrite retains
/// every seed body byte, so the full valid ticket is still present):
/// four declared entries against three carried ones is the typed
/// `Decode` refusal with no frames and EMPTY session and counter
/// stores; (3) the SAME context accepting the ORIGINAL unchanged valid
/// ticket proves both refusals mutated nothing and consumes the counter
/// exactly once (`counters.len() == 1`); (4) replaying that same
/// now-consumed ticket on the same context is the typed
/// `BadProof { backoff_ms: 0 }` refusal with the state still exactly one
/// session / one counter lineage. The ticket is never re-issued and no
/// fresh context is built for the follow-ups.
#[test]
fn refused_parse_preserves_counter_then_ticket_consumed_once() {
    let cores = Arc::new(FixtureCores::open());
    let ctx = cores.connection();
    let ticket = fresh_ticket(&cores);
    let seed = resume_init_seed(ticket);
    // Phase 1: midpoint prefix refuses before counter advancement.
    let truncated = proper_prefixes(&seed)
        .into_iter()
        .nth(seed.len() / 2)
        .expect("mid-frame prefix exists");
    let input = hex_head(&truncated);
    let ctx_a = Arc::clone(&ctx);
    let (refused, refused_written) = with_watchdog(
        format!("resume state refusal checkpoint; input={input}"),
        move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("case runtime");
            runtime.block_on(run_one(&ctx_a, truncated, false))
        },
    );
    match refused {
        Err(HandshakeError::Decode) => {}
        other => panic!("resume state: expected Decode refusal, got {other:?}; input={input}"),
    }
    assert!(
        refused_written.is_empty(),
        "resume state: parse refusal wrote frames"
    );
    assert!(
        cores.session_store.is_empty() && cores.counters.is_empty(),
        "resume state: parse refusal mutated session/counter state (sessions {}, counters {})",
        cores.session_store.len(),
        cores.counters.len()
    );
    // Phase 2: same ticket/context with count 4 and only 3 entries.
    let over_declared = rewrite_map_count(&seed, 4).expect("over-count map rewrite");
    assert_ne!(
        over_declared, seed,
        "resume state: over-count rewrite changed no byte"
    );
    let input = hex_head(&over_declared);
    let ctx_b = Arc::clone(&ctx);
    let (malformed, malformed_written) = with_watchdog(
        format!("resume state over-declared map refusal; input={input}"),
        move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("case runtime");
            runtime.block_on(run_one(&ctx_b, over_declared, false))
        },
    );
    match malformed {
        Err(HandshakeError::Decode) => {}
        other => {
            panic!("resume state: over-declared map expected Decode refusal, got {other:?}; input={input}")
        }
    }
    assert!(
        malformed_written.is_empty(),
        "resume state: over-declared map refusal wrote frames"
    );
    assert!(
        cores.session_store.is_empty() && cores.counters.is_empty(),
        "resume state: over-declared map refusal mutated session/counter state (sessions {}, counters {})",
        cores.session_store.len(),
        cores.counters.len()
    );
    // Phase 3: both parse refusals must leave the original ticket usable.
    let frame = seed.clone();
    let input = hex_head(&frame);
    let ctx_c = Arc::clone(&ctx);
    let (accepted, accepted_written) = with_watchdog(
        format!("resume state accepted replay; input={input}"),
        move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("case runtime");
            runtime.block_on(run_one(&ctx_c, frame, false))
        },
    );
    let sid = accepted.ok().unwrap_or_else(|| {
        panic!(
            "resume state: original valid ticket refused after parse-only refusals; input={input}"
        )
    });
    assert_resume_ok_stable(&cores, sid, &accepted_written, "resume state", 1);
    assert_eq!(
        cores.counters.len(),
        1,
        "resume state: accepted replay must consume exactly one counter lineage"
    );
    let frame = seed;
    let input = hex_head(&frame);
    let ctx_c = Arc::clone(&ctx);
    let (replay, replay_written) = with_watchdog(
        format!("resume state replay refusal; input={input}"),
        move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("case runtime");
            runtime.block_on(run_one(&ctx_c, frame, false))
        },
    );
    match replay {
        Err(HandshakeError::BadProof { backoff_ms: 0 }) => {}
        other => panic!("resume state: expected replay BadProof refusal, got {other:?}"),
    }
    assert!(
        replay_written.is_empty(),
        "resume state: replay refusal wrote frames"
    );
    assert_eq!(
        cores.session_store.len(),
        1,
        "resume state: replay refusal changed the session count"
    );
    assert_eq!(
        cores.counters.len(),
        1,
        "resume state: replay refusal changed the counter lineage count"
    );
}

/// Direct `run_resume` trailing-byte refusal followed by acceptance of the
/// identical valid producer frame on the same context.
#[test]
fn trailing_byte_run_resume_decode_refusal_valid_control_accepted() {
    let cores = Arc::new(FixtureCores::open());
    let ctx = cores.connection();
    let frame = resume_init_seed(fresh_ticket(&cores));
    let mut trailing = frame.clone();
    trailing.push(0x01);
    let input = hex_head(&trailing);
    let ctx_ref = Arc::clone(&ctx);
    let (outcome, written) = with_watchdog(
        format!("run_resume trailing byte; input={input}"),
        move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("case runtime");
            runtime.block_on(run_one(&ctx_ref, trailing, false))
        },
    );
    match outcome {
        Err(HandshakeError::Decode) => {}
        other => panic!("run_resume trailing byte: expected Decode, got {other:?}; input={input}"),
    }
    assert!(
        written.is_empty(),
        "run_resume trailing byte refusal wrote frames"
    );
    assert!(
        cores.session_store.is_empty(),
        "run_resume trailing byte refusal published a session"
    );
    assert!(
        cores.counters.is_empty(),
        "run_resume trailing byte refusal advanced counters"
    );

    // Directly call the same consumer with the valid producer frame.
    let input = hex_head(&frame);
    let ctx_ref = Arc::clone(&ctx);
    let (control, control_written) = with_watchdog(
        format!("run_resume trailing-byte control; input={input}"),
        move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("case runtime");
            runtime.block_on(run_one(&ctx_ref, frame, false))
        },
    );
    let sid = control.unwrap_or_else(|error| {
        panic!("valid run_resume control refused: {error:?}; input={input}")
    });
    assert_resume_ok_stable(
        &cores,
        sid,
        &control_written,
        "run_resume trailing-byte control",
        1,
    );
}
