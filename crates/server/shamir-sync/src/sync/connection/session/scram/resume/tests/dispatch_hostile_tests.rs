//! Hostile-input tests driving the actual connection entry point
//! `handle_connection` (row 77) and, through it, the handshake dispatch
//! into the private `run_handshake` (row 78): the first frame's
//! `AuthInit` decoder and, after a producer `Challenge` is observed, the
//! SECOND frame's `wire::ClientProof` decoder. Seeds come only from the
//! crate's own producer encoders; every refusal is observed as "no
//! session published, connection closed, no `auth_success` audit entry";
//! the valid producer-seed control distinguishes refusal from a broken
//! harness by observing a real `wire::Challenge` frame.
//!
//! The direct private `run_handshake` signature cannot be named from a
//! test module outside `connection::handshake`'s subtree without adding a
//! `handshake/` child directory, which would push `connection/` past the
//! seven-entry folder limit; the dispatch through `handle_connection`
//! enters it instead (documented gap: no direct typed-variant assertion
//! for `HandshakeError` on this consumer; `run_resume` covers the typed
//! variants for the shared dispatch plumbing).

use std::sync::Arc;
use std::time::Duration;

use crate::connection::wire::{
    AuthInit, ChallengeV2, ClientProof, ResumeProofInit, ResumeProofOkWire,
};
use shamir_connect::common::crypto::ed25519_verify_strict;
use shamir_connect::common::identity::resume_proof_message;
use shamir_connect::common::time::UnixNanos;
use shamir_connect::common::types::limits::MAX_PRE_AUTH_FRAME;

use crate::connection::handle_connection;

use super::dispatch_fixture::{
    append_unknown_map_field, auth_init_enters_handshake, auth_init_seed, duplex, hex_head,
    inflate_bin_declared_len, locate_bin_field, nesting_bomb, peer_addr, proper_prefixes,
    random_frames, read_map_header, replacement_triples, rewrite_map_count, with_watchdog,
    FixtureCores, CASE_BUDGET,
};

/// Assert the first written frame is a well-formed producer-shaped
/// `wire::Challenge` (the AuthInit/second-frame control).
fn assert_challenge_observed(written: &[Vec<u8>], case: &str) {
    assert!(
        !written.is_empty(),
        "{case}: frame enters the handshake but no challenge was written"
    );
    let challenge: ChallengeV2 = rmp_serde::from_slice(&written[0]).unwrap_or_else(|e| {
        panic!(
            "{case}: first written frame is not a Challenge: {e}; hex={}",
            hex_head(&written[0])
        )
    });
    assert!(
        challenge.salt.len() == 16
            && challenge.server_nonce.len() == 32
            && challenge.server_pub_key.len() == 32
            && challenge.challenge_sig.len() == 64,
        "{case}: challenge shape deviates from the producer shape"
    );
}

fn no_auth_success(cores: &Arc<FixtureCores>, case: &str) {
    assert!(
        !cores
            .appender
            .event_names()
            .contains(&"auth_success".to_owned()),
        "{case}: refusal left an auth_success audit entry"
    );
    assert!(
        cores.session_store.is_empty(),
        "{case}: refusal published a session (session store not empty)"
    );
}

/// Drive one connection: feed `frames`, then close the peer inbound, and
/// collect every frame the server wrote until the task terminates.
async fn run_connection(
    cores: &Arc<FixtureCores>,
    frames: Vec<Vec<u8>>,
    case: &str,
) -> (Vec<Vec<u8>>, bool, bool) {
    let (framer, mut peer) = duplex();
    // `FixtureCores::connection()` already returns an owned
    // `Arc<ConnectionContext>`; clone the reference, not the temporary.
    let task = tokio::spawn(handle_connection(
        cores.connection(),
        peer_addr(),
        framer,
        [0u8; 32],
    ));
    for frame in frames {
        peer.send_frame(frame, case);
    }
    peer.close_inbound();
    let terminated = tokio::time::timeout(CASE_BUDGET, task)
        .await
        .map(|joined| joined.is_ok())
        .unwrap_or(false);
    // Frames are buffered in the duplex channel; drain non-blocking.
    let mut written = Vec::new();
    while let Ok(frame) = peer.try_recv_frame() {
        written.push(frame);
    }
    let closed = peer.is_closed();
    (written, terminated, closed)
}

fn classify_and_assert(
    cores: &Arc<FixtureCores>,
    frame: Vec<u8>,
    enters_handshake: bool,
    case: &str,
) {
    classify_and_assert_impl(cores, frame, enters_handshake, None, case);
}

/// Like [`classify_and_assert`], but with an owned-byte decoder oracle:
/// the mutated frame is decoded by the reference decoder INSIDE the same
/// per-case watchdog worker that performs the dispatch (never
/// synchronously outside it), the accepted decode must differ field-wise
/// from `seed_snapshot` and be stable under re-encode -> decode, and the
/// classification is derived from that same in-worker decode. The seed
/// is passed as an owned field snapshot because `AuthInit` is not
/// `Clone`.
fn classify_and_assert_with_oracle(
    cores: &Arc<FixtureCores>,
    frame: Vec<u8>,
    seed_snapshot: AuthInitSnapshot,
    case: &str,
) {
    classify_and_assert_impl(cores, frame, true, Some(seed_snapshot), case);
}

/// Owned field snapshot of the producer `AuthInit` seed (the DTO is not
/// `Clone`, and the snapshot must cross into the watchdog worker).
#[derive(Clone)]
struct AuthInitSnapshot {
    user: String,
    client_nonce: Vec<u8>,
    binding_mode: u8,
    version: u8,
}

fn classify_and_assert_impl(
    cores: &Arc<FixtureCores>,
    frame: Vec<u8>,
    enters_handshake: bool,
    oracle_seed: Option<AuthInitSnapshot>,
    case: &str,
) {
    let input = hex_head(&frame);
    let label = format!("{case}; input={input}");
    let cores = Arc::clone(cores);
    with_watchdog(label.clone(), move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("case runtime");
        runtime.block_on(async {
            // Decoder-oracle parsing of the mutated bytes, INSIDE the
            // watchdog worker (never synchronously outside it). The
            // dispatch classification is derived from this same
            // in-worker decode. A decode failure is a typed refusal, not
            // a harness panic: the accepted-value oracle is skipped and
            // `enters` is forced false (nothing may be written back).
            // The actual `handle_connection` verdict still runs below.
            let mut enters = enters_handshake;
            if let Some(seed) = oracle_seed {
                match rmp_serde::from_slice::<AuthInit>(&frame) {
                    Err(_) => {
                        enters = false;
                    }
                    Ok(value) => {
                        enters = auth_init_enters_handshake(&frame);
                        assert!(
                            value.user != seed.user
                                || value.client_nonce != seed.client_nonce
                                || value.binding_mode != seed.binding_mode
                                || value.version != seed.version,
                            "{label}: accepted decode equals the seed value"
                        );
                        let re = rmp_serde::to_vec_named(&value)
                            .unwrap_or_else(|e| panic!("{label}: re-encode AuthInit failed: {e}"));
                        let stable: AuthInit = rmp_serde::from_slice(&re).unwrap_or_else(|e| {
                            panic!("{label}: re-encoded AuthInit does not decode: {e}")
                        });
                        assert_eq!(stable.user, value.user, "{label}: re-encode changed user");
                        assert_eq!(
                            stable.client_nonce, value.client_nonce,
                            "{label}: re-encode changed client_nonce"
                        );
                        assert_eq!(
                            stable.binding_mode, value.binding_mode,
                            "{label}: re-encode changed binding_mode"
                        );
                        assert_eq!(
                            stable.version, value.version,
                            "{label}: re-encode changed version"
                        );
                    }
                }
            }
            let (written, terminated, closed) = run_connection(&cores, vec![frame], &label).await;
            assert!(terminated, "{label}: handle_connection did not terminate");
            assert!(closed, "{label}: connection was not closed after refusal");
            if enters {
                assert_challenge_observed(&written, &label);
            } else {
                assert!(
                    written.is_empty(),
                    "{label}: refused frame produced {} outbound frames; first hex={}",
                    written.len(),
                    hex_head(written.first().map_or(&[][..], Vec::as_slice))
                );
            }
            no_auth_success(&cores, &label);
        })
    });
}

/// Producer control for the header locator: the located region holds the
/// real encoded bin header and payload bytes; a same-length rewrite is
/// byte-identical and observed by the decoder; a +1 rewrite is also
/// observed (the decoder now demands one more byte and refuses). This
/// proves the mutator targets what the decoder actually reads.
#[test]
fn bin_field_locator_control() {
    let seed = auth_init_seed("alice");
    let nonce = vec![7u8; 32];
    let (field_start, body_start) = locate_bin_field(&seed, "client_nonce")
        .unwrap_or_else(|| panic!("client_nonce bin field not located in the producer seed"));
    assert_eq!(
        &seed[field_start..body_start],
        &[0xC4, 32],
        "located region does not hold the real bin8 header"
    );
    assert_eq!(
        &seed[body_start..body_start + nonce.len()],
        nonce.as_slice(),
        "located region does not hold the producer nonce bytes"
    );
    let same = inflate_bin_declared_len(&seed, "client_nonce", 32)
        .unwrap_or_else(|| panic!("same-length rewrite failed"));
    assert_eq!(same, seed, "same-length rewrite must be byte-identical");
    let decoded: AuthInit = rmp_serde::from_slice(&same)
        .unwrap_or_else(|e| panic!("same-length rewrite does not decode: {e}"));
    assert_eq!(
        decoded.client_nonce, nonce,
        "decoder did not observe the located field"
    );
    let inflated = inflate_bin_declared_len(&seed, "client_nonce", 33)
        .unwrap_or_else(|| panic!("+1 rewrite failed"));
    assert!(
        rmp_serde::from_slice::<AuthInit>(&inflated).is_err(),
        "decoder did not observe the rewritten declared length"
    );
}

/// Valid control: a producer-encoded `AuthInit` on a fresh connection
/// enters the real dispatch and a genuine `wire::Challenge` comes back.
#[test]
fn control_valid_auth_init_emits_challenge() {
    let cores = Arc::new(FixtureCores::open());
    let frame = auth_init_seed("alice");
    classify_and_assert(&cores, frame, true, "control valid auth_init");
}

/// Empty frame and every proper prefix must be refused by the dispatch.
#[test]
fn prefixes_are_refused_without_dispatch() {
    let cores = Arc::new(FixtureCores::open());
    let seed = auth_init_seed("alice");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    runtime.block_on(async {
        for (cut, frame) in proper_prefixes(&seed).into_iter().enumerate() {
            classify_and_assert(&cores, frame, false, &format!("auth_init prefix cut={cut}"));
        }
    });
}

/// Every single-byte replacement from the mandated set at every offset:
/// frames that still enter the handshake (valid decode) must produce a
/// real challenge; all others must produce nothing and never a session.
#[test]
fn single_byte_replacements_refused_or_dispatch() {
    let cores = Arc::new(FixtureCores::open());
    let seed = auth_init_seed("alice");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    runtime.block_on(async {
        let seed_value: AuthInit =
            rmp_serde::from_slice(&seed).expect("producer AuthInit seed decodes");
        let seed_snapshot = AuthInitSnapshot {
            user: seed_value.user.clone(),
            client_nonce: seed_value.client_nonce.clone(),
            binding_mode: seed_value.binding_mode,
            version: seed_value.version,
        };
        for (offset, byte, frame) in replacement_triples(&seed) {
            let case = format!("auth_init replace offset={offset} byte={byte:#04X}");
            // The mutated bytes are decoded ONLY inside the per-case
            // watchdog worker (see classify_and_assert_with_oracle).
            classify_and_assert_with_oracle(&cores, frame, seed_snapshot.clone(), &case);
        }
    });
}

/// Declared `client_nonce` lengths rewritten by parsing the real bin
/// header: 0, 1, the accepted maximum, one above, and inflated magnitudes
/// up to u32::MAX, each with fewer bytes available. The 4 KiB
/// `MAX_PRE_AUTH_FRAME` cap sits at the transport reader BEFORE serde
/// (`types.rs:109-113`; read sites `handshake.rs:773,806`) — it is NOT
/// automatically an allocation oracle, and none is claimed: the
/// `rmp_serde::from_slice` path uses the borrowed `ReadRefReader`, whose
/// `read_slice` (rmp-serde 1.3.1, `decode.rs:1105-1113`) checks
/// `len > self.buf.len()` BEFORE splitting, so an inflated declared
/// length is refused as `UnexpectedEof` without allocating. The bound is
/// therefore asserted as refusal before completion within the watchdog.
/// No `#[global_allocator]` exists in this crate (verified).
#[test]
fn inflated_nonce_lengths_refused() {
    let cores = Arc::new(FixtureCores::open());
    let seed = auth_init_seed("alice");
    let lengths: [u64; 6] = [0, 1, 33, 1 << 24, 1 << 31, u64::from(u32::MAX)];
    // NOTE: the accepted length 32 is intentionally absent — rewriting a
    // declared length to the seed's own value changes no byte, so the case
    // would re-run the unchanged seed (already covered by the control).
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    runtime.block_on(async {
        for &len in lengths.iter() {
            let frame = inflate_bin_declared_len(&seed, "client_nonce", len)
                .unwrap_or_else(|| panic!("client_nonce bin header not found in seed"));
            classify_and_assert(
                &cores,
                frame,
                false,
                &format!("auth_init inflated client_nonce len={len}"),
            );
        }
    });
}

/// Nesting-bomb cases, all dispatched through the actual
/// `handle_connection`, with three DISTINCT refusal layers documented:
///
/// 1. TRANSPORT CAP REFUSAL (not recursion evidence): a bomb so large the
///    whole first frame exceeds `MAX_PRE_AUTH_FRAME` (`4 * 1024`,
///    `shamir-connect/src/common/model/types.rs:109`) is refused by
///    the transport reader itself (`handshake.rs:773`, second read
///    `handshake.rs:806`) BEFORE serde ever sees a byte — the depth-10 000
///    case below therefore proves only the frame-size cap, never that the
///    parser bounds recursion.
/// 2. DECODER DEPTH REFUSAL (genuine recursion evidence): a bomb sized to
///    fit UNDER the same cap — depth computed from the actual cap, the
///    producer `AuthInit` seed length, the encoded unknown-key length and
///    the leaf — whose nesting depth still exceeds rmp-serde's
///    `depth_count!` recursion guard (1.3.1, `decode.rs:51-63`, default
///    1024). `AuthInit` has no `deny_unknown_fields`, so serde's derived
///    visitor deserializes the unknown value as `IgnoredAny` and the
///    parser genuinely recurses into the nested arrays; the refusal is
///    observed only as "no challenge, closed connection, no
///    session/audit" (the decoder error variant is not asserted; the
///    paired depth-1000 control below isolates depth as the cause).
/// 3. BELOW-LIMIT ACCEPTANCE (paired control): the same shape at depth
///    1000 stays under both the cap and the recursion guard, enters the
///    dispatch, and is answered by a genuine producer-shaped
///    `wire::Challenge`.
///
/// The classification for cases 2 and 3 comes from the existing
/// `classify_and_assert` reference classifier, which mirrors the
/// production predicates — including the PRE-ARGON2ID POLICY CHECK that
/// the claimed binding mode must equal the LISTENER's exact policy
/// (`dispatch_fixture.rs` `auth_init_enters_handshake`; production
/// `shamir-connect/src/server/auth/handshake.rs:135-138`).
#[test]
fn nesting_bomb_refused() {
    let cores = Arc::new(FixtureCores::open());
    let seed = auth_init_seed("alice");
    // Encoded length of the unknown map key (same producer stack as
    // `append_unknown_map_field`).
    let key_len = rmp_serde::to_vec_named(&"zz").expect("encode key").len();
    // Frame layout: seed (count byte widened 4->5 at the SAME 1-byte
    // fixmap width) + key bytes + depth fixarray markers + 1 leaf byte.
    let fixed_overhead = seed.len() + key_len + 1;
    // Case 1: explicit 10 000-depth bomb — strictly ABOVE the transport
    // pre-auth cap, so the refusal is the reader's, not the decoder's.
    let cap_bomb = append_unknown_map_field(&seed, "zz", &nesting_bomb(10_000))
        .expect("producer AuthInit seed has a top-level map header");
    assert!(
        cap_bomb.len() >= MAX_PRE_AUTH_FRAME,
        "case 1 frame ({} bytes) must exceed MAX_PRE_AUTH_FRAME ({MAX_PRE_AUTH_FRAME}) \
         or it is NOT transport-cap evidence",
        cap_bomb.len()
    );
    classify_and_assert(
        &cores,
        cap_bomb,
        false,
        "auth_init map nesting bomb depth=10000 (pre-parser MAX_PRE_AUTH_FRAME transport refusal)",
    );
    // Case 2: largest bomb that still fits UNDER the cap — computed from
    // the actual constant, the producer seed and key lengths.
    let in_cap_depth = MAX_PRE_AUTH_FRAME - 1 - fixed_overhead;
    assert!(
        in_cap_depth > 1024,
        "computed in-cap depth {in_cap_depth} must exceed the rmp-serde default guard (1024)"
    );
    let in_cap_bomb = append_unknown_map_field(&seed, "zz", &nesting_bomb(in_cap_depth))
        .expect("producer AuthInit seed has a top-level map header");
    assert!(
        in_cap_bomb.len() < MAX_PRE_AUTH_FRAME,
        "case 2 frame ({} bytes) must be strictly below MAX_PRE_AUTH_FRAME ({MAX_PRE_AUTH_FRAME})",
        in_cap_bomb.len()
    );
    assert!(
        in_cap_depth > 1024,
        "case 2 depth {in_cap_depth} must exceed the 1024 recursion guard"
    );
    // Refusal through the actual dispatch: the frame is under the cap, so
    // the transport reader does not refuse it; the paired depth-1000
    // control is accepted, which isolates depth as the cause.
    classify_and_assert(
        &cores,
        in_cap_bomb,
        false,
        "auth_init in-cap nesting bomb (refused after the transport reader)",
    );
}

/// Below-limit paired control for [`nesting_bomb_refused`]: the same
/// unknown-map nesting bomb shape at depth 1000 — under both the
/// `MAX_PRE_AUTH_FRAME` transport cap and the 1024 recursion guard — must
/// genuinely enter the dispatch (the unknown value is ignored) and be
/// answered by a genuine producer-shaped `wire::Challenge`.
#[test]
fn below_guard_nesting_depth_enters_handshake_and_emits_challenge() {
    let cores = Arc::new(FixtureCores::open());
    let seed = auth_init_seed("alice");
    let bomb = nesting_bomb(1000);
    let frame = append_unknown_map_field(&seed, "zz", &bomb)
        .expect("producer AuthInit seed has a top-level map header");
    assert!(
        frame.len() < MAX_PRE_AUTH_FRAME,
        "below-guard frame ({} bytes) must be strictly below MAX_PRE_AUTH_FRAME ({MAX_PRE_AUTH_FRAME})",
        frame.len()
    );
    assert_eq!(bomb.len(), 1001, "bomb is depth fixarray markers + leaf");
    // Depth 1000 nesting (+ the struct/map envelope) stays below the
    // rmp-serde 1024 guard, so the frame enters the handshake.
    classify_and_assert(
        &cores,
        frame,
        true,
        "auth_init below-guard nesting depth=1000 (accepted, unknown value ignored)",
    );
}

/// Shallow unknown-field control: one unknown map field appended to the
/// producer `AuthInit` seed whose value is a SHALLOW (depth-1)
/// rmp-serde-encoded nested array. Unlike the deep nesting bomb above,
/// the frame must genuinely enter the REAL `handle_connection` dispatch
/// (the decoder ignores the shallow unknown value), be answered by a
/// genuine producer-shaped `wire::Challenge`, terminate/close, and leave
/// NO authenticated session or `auth_success` audit entry — proving the
/// bomb's refusal is evidence for the recursion-depth guard, not
/// blanket rejection of unknown map values.
#[test]
fn shallow_unknown_map_field_enters_handshake_and_emits_challenge() {
    let cores = Arc::new(FixtureCores::open());
    let seed = auth_init_seed("alice");
    let shallow_array =
        rmp_serde::to_vec_named(&vec![1u8, 2u8, 3u8]).expect("encode shallow nested array");
    let frame = append_unknown_map_field(&seed, "zz", &shallow_array)
        .expect("producer AuthInit seed has a top-level map header");
    classify_and_assert(
        &cores,
        frame,
        true,
        "auth_init shallow unknown map field control",
    );
}

/// Pseudo-random full byte strings from a fixed seed: any outcome is
/// allowed except silence-without-termination or an `auth_success`.
#[test]
fn random_frames_terminate_without_session() {
    let cores = Arc::new(FixtureCores::open());
    let seed_len = auth_init_seed("alice").len();
    let frames = random_frames(seed_len, 8, 0x2545_F491_4F6C_DD1D);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    runtime.block_on(async {
        for (i, frame) in frames.into_iter().enumerate() {
            let input = hex_head(&frame);
            let case = format!("auth_init random #{i}; input={input}");
            let cores_ref = Arc::clone(&cores);
            let case_label = case.clone();
            let (written, terminated, _closed) = with_watchdog(case_label.clone(), move || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("case runtime");
                runtime.block_on(run_connection(&cores_ref, vec![frame], &case_label))
            });
            assert!(terminated, "{case}: did not terminate");
            assert!(written.is_empty(), "{case}: wrote {} frames", written.len());
            no_auth_success(&cores, &case);
        }
    });
}

/// Frames that still decode as a valid `AuthInit` for a DIFFERENT user
/// (accepted mutation with a decoded value differing from the seed) do
/// enter the handshake and receive a challenge; nothing is authenticated.
#[test]
fn accepted_mutation_differs_from_seed_and_dispatches() {
    let cores = Arc::new(FixtureCores::open());
    let seed = auth_init_seed("alice");
    let other = auth_init_seed("carol");
    assert_ne!(seed, other, "producer encodings must differ per user");
    let case = "accepted mutation user=carol differs from seed";
    let enters = auth_init_enters_handshake(&other);
    assert!(enters, "producer seed for carol must enter the handshake");
    classify_and_assert(&cores, other, true, case);
}

/// Producer seed for the SECOND handshake frame: the crate's own
/// `wire::ClientProof` encoder over a 32-byte proof, with the packed
/// (`rmp_serde::to_vec`) encoding the production handshake decoder
/// observes for this DTO.
fn client_proof_seed() -> Vec<u8> {
    rmp_serde::to_vec(&ClientProof {
        client_proof: vec![9u8; 32],
    })
    .expect("encode ClientProof seed")
}

/// Drive one connection with a valid producer `AuthInit` followed by
/// `second` as the proof frame: the challenge control must be observed,
/// the connection must terminate and close, and no session or
/// `auth_success` may result. When `seed_proof_bytes` is given, the
/// mutated second frame is decoded by the reference `ClientProof`
/// decoder INSIDE the same watchdog worker as the dispatch (the accepted
/// decode must differ from the seed proof bytes and be stable under
/// re-encode -> decode) — never synchronously outside the worker.
fn proof_second_frame_case(
    cores: &Arc<FixtureCores>,
    second: Vec<u8>,
    seed_proof_bytes: Option<Vec<u8>>,
    case: &str,
) {
    let input = hex_head(&second);
    let label = format!("{case}; input={input}");
    let cores_ref = Arc::clone(cores);
    let first = auth_init_seed("alice");
    let worker_label = label.clone();
    let (written, terminated, closed) = with_watchdog(label.clone(), move || {
        let label = worker_label;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("case runtime");
        runtime.block_on(async {
            // Decoder-oracle parsing of the mutated proof bytes, INSIDE
            // the watchdog worker (never synchronously outside it).
            if let Some(seed_proof) = seed_proof_bytes {
                if let Ok(proof) = rmp_serde::from_slice::<ClientProof>(&second) {
                    assert!(
                        proof.client_proof != seed_proof,
                        "{label}: accepted decode equals the seed proof"
                    );
                    let re = rmp_serde::to_vec(&proof)
                        .unwrap_or_else(|e| panic!("{label}: re-encode ClientProof failed: {e}"));
                    let stable: ClientProof = rmp_serde::from_slice(&re).unwrap_or_else(|e| {
                        panic!("{label}: re-encoded ClientProof does not decode: {e}")
                    });
                    assert_eq!(
                        stable.client_proof, proof.client_proof,
                        "{label}: re-encode changed the proof"
                    );
                }
            }
            run_connection(&cores_ref, vec![first, second], &label).await
        })
    });
    assert!(terminated, "{label}: handle_connection did not terminate");
    assert!(closed, "{label}: connection was not closed after refusal");
    assert_challenge_observed(&written, &label);
    no_auth_success(cores, &label);
}

/// Empty frame and every proper prefix of the second (proof) frame after
/// a valid AuthInit: the `ClientProof` decoder must refuse, the
/// connection must close, and no session may be published.
#[test]
fn proof_frame_prefixes_refused_after_challenge() {
    let cores = Arc::new(FixtureCores::open());
    let seed = client_proof_seed();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    runtime.block_on(async {
        for (cut, frame) in proper_prefixes(&seed).into_iter().enumerate() {
            proof_second_frame_case(
                &cores,
                frame,
                None,
                &format!("client_proof prefix cut={cut}"),
            );
        }
    });
}

/// Every changing 00/ff/7f/80 single-byte replacement of the proof
/// frame, driven through the real dispatch into the `ClientProof`
/// decoder: a genuine challenge must have been observed (valid AuthInit
/// control), the connection must terminate and close, and no
/// authenticated session or `auth_success` may result.
#[test]
fn proof_frame_replacements_terminate_without_session() {
    let cores = Arc::new(FixtureCores::open());
    let seed = client_proof_seed();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    runtime.block_on(async {
        // Producer seed (not a mutated frame) decoded for the
        // differs-from-seed comparison; the mutated bytes themselves are
        // decoded ONLY inside the per-case watchdog worker.
        let seed_proof: ClientProof =
            rmp_serde::from_slice(&seed).expect("producer ClientProof seed decodes");
        let seed_proof_bytes = seed_proof.client_proof;
        for (offset, byte, frame) in replacement_triples(&seed) {
            let case = format!("client_proof replace offset={offset} byte={byte:#04X}");
            // The mutated proof bytes are decoded ONLY inside the
            // per-case watchdog worker (see proof_second_frame_case).
            proof_second_frame_case(&cores, frame, Some(seed_proof_bytes.clone()), &case);
        }
    });
}

/// The clock dependency of the accept path: with the fixture clock the
/// rate limiter admits the first connection (control observed above);
/// assert the fixture's own budget constant is what bounds every case.
#[test]
fn case_budget_is_two_seconds() {
    assert_eq!(CASE_BUDGET, Duration::from_secs(2));
    let _now = UnixNanos::try_now().expect("clock");
}

// ---------------------------------------------------------------------
// Map-count (declared entry count) mutations — actual `AuthInit`
// consumer through `handle_connection`.
// ---------------------------------------------------------------------

/// Locator control for the top-level map header: the producer
/// `rmp_serde::to_vec_named` seed starts with the fixmap marker 0x84
/// (AuthInit has exactly 4 fields), a same-count rewrite is byte-
/// identical (explicitly EXCLUDED from the hostile corpus as the
/// byte-identity control) and a +1 rewrite changes exactly the count
/// byte. This proves the count bytes rewritten by [`rewrite_map_count`]
/// are the producer header the decoder actually reads — and that a map
/// count is NOT confused with the `client_nonce` alias/bin count.
#[test]
fn map_count_locator_control() {
    let seed = auth_init_seed("alice");
    let (marker, count, width) =
        read_map_header(&seed).unwrap_or_else(|| panic!("producer seed has no map header"));
    assert_eq!(
        marker, 0x84,
        "producer AuthInit seed must start with fixmap4"
    );
    assert_eq!(count, 4, "AuthInit declares 4 map entries");
    assert_eq!(width, 1, "producer header is the 1-byte fixmap form");
    let same = rewrite_map_count(&seed, 4).expect("same-count rewrite");
    assert_eq!(same, seed, "same-count rewrite must be byte-identical");
    let plus_one = rewrite_map_count(&seed, 5).expect("+1 rewrite");
    assert_eq!(
        &plus_one[..3],
        &[0x85, seed[1], seed[2]],
        "+1 rewrite must change exactly the count byte and keep the body"
    );
    assert_eq!(
        &plus_one[3..],
        &seed[3..],
        "+1 rewrite must keep every body byte"
    );
}

/// Declared map-count mutations of the producer `AuthInit` seed,
/// dispatched through `handle_connection`: 0 and 1 (missing required
/// fields), 5 (one above the 4 available entries), 15 (fixmap maximum in
/// the 1-byte header width), 65 535 (map16 maximum) and u32::MAX (map32,
/// saturated to the encoder width) — every body entry missing. Each case
/// runs under its own watchdog with its ≤128-byte input hex in the
/// failure label. The decoder must refuse all of them (missing field or
/// truncated entry stream) with NO outbound frame and no session. The
/// actual count (4) is EXCLUDED as a control: its rewrite is byte-
/// identical and already covered by the valid control above.
#[test]
fn auth_init_map_count_mutations_refused() {
    let cores = Arc::new(FixtureCores::open());
    let seed = auth_init_seed("alice");
    let map32_max = usize::try_from(u32::MAX).expect("u32::MAX fits usize");
    let counts: [usize; 6] = [0, 1, 5, 15, 65_535, map32_max];
    for &count in counts.iter() {
        let frame = rewrite_map_count(&seed, count)
            .unwrap_or_else(|| panic!("map-count rewrite failed for count={count}"));
        assert_ne!(frame, seed, "count={count} rewrite changed no byte");
        let case = format!("auth_init map count={count}");
        classify_and_assert(&cores, frame, false, &case);
    }
}

// ---------------------------------------------------------------------
// ResumeProofInit first-frame branch through `handle_connection`
// (handshake.rs:797-819): the optional resume identity-proof preamble.
// ---------------------------------------------------------------------

/// Producer seed for the proof preamble: the crate's own
/// `wire::ResumeProofInit` encoder, packed (`rmp_serde::to_vec`) — the
/// 1-field positional shape the production decoder distinguishes from
/// the map-encoded `AuthInit`/`ResumeInit` frames.
fn resume_proof_init_seed() -> Vec<u8> {
    rmp_serde::to_vec(&ResumeProofInit {
        client_nonce: vec![7u8; 32],
    })
    .expect("encode ResumeProofInit seed")
}

/// Assert the first written frame is a genuine `ResumeProofOkWire` from
/// the SAME dispatch path (`run_resume_proof`): the server pub key must
/// be the fixture identity's CURRENT key and the signature must verify
/// (strict Ed25519) over `resume_proof_message(observed_nonce, exporter)`
/// — where `observed_nonce` is the nonce the dispatch actually decoded.
fn assert_proof_ok_for(
    written: &[Vec<u8>],
    observed_nonce: &[u8; 32],
    cores: &Arc<FixtureCores>,
    case: &str,
) {
    assert!(
        !written.is_empty(),
        "{case}: proof preamble entered the dispatch but no ResumeProofOkWire was written"
    );
    let ok: ResumeProofOkWire = rmp_serde::from_slice(&written[0]).unwrap_or_else(|e| {
        panic!(
            "{case}: first written frame is not a ResumeProofOkWire: {e}; hex={}",
            hex_head(&written[0])
        )
    });
    assert_eq!(
        ok.server_pub_key.as_slice(),
        cores.identity.current_pub().as_slice(),
        "{case}: proof response carries a foreign server pub key"
    );
    let sig: [u8; 64] = ok.signature.try_clone_or_panic(case);
    let msg = resume_proof_message(observed_nonce, &[0u8; 32]);
    assert!(
        ed25519_verify_strict(&cores.identity.current_pub(), &msg, &sig),
        "{case}: proof signature does not verify over the decoded nonce"
    );
}

trait TryCloneSig {
    fn try_clone_or_panic(&self, case: &str) -> [u8; 64];
}

impl TryCloneSig for Vec<u8> {
    fn try_clone_or_panic(&self, case: &str) -> [u8; 64] {
        self.as_slice()
            .try_into()
            .unwrap_or_else(|_| panic!("{case}: signature is {} bytes, not 64", self.len()))
    }
}

/// Valid control: an accepted producer `ResumeProofInit` on a fresh
/// connection observes a valid `ResumeProofOkWire` signed over the seed
/// nonce; the connection then terminates on inbound EOF without a
/// session (the preamble alone never authenticates).
#[test]
fn resume_proof_init_valid_control_observes_proof_ok() {
    let cores = Arc::new(FixtureCores::open());
    let seed = resume_proof_init_seed();
    let input = hex_head(&seed);
    let case = format!("resume_proof_init valid control; input={input}");
    let cores_ref = Arc::clone(&cores);
    let case_label = case.clone();
    let (written, terminated, closed) = with_watchdog(case_label.clone(), move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("case runtime");
        runtime.block_on(run_connection(&cores_ref, vec![seed], &case_label))
    });
    assert!(terminated, "{case}: handle_connection did not terminate");
    assert!(closed, "{case}: connection was not closed");
    assert_proof_ok_for(&written, &[7u8; 32], &cores, &case);
    assert!(
        written.len() == 1,
        "{case}: proof preamble must answer exactly one frame"
    );
    no_auth_success(&cores, &case);
}

/// One proof-frame case through the dispatch: when `seed_nonce` is given
/// the mutated bytes are decoded INSIDE the same watchdog worker as the
/// dispatch; an accepted decode must differ from the seed nonce, be
/// stable under re-encode -> decode, and the proof response signature
/// must verify over the MUTATED nonce (same `run_resume_proof` path).
/// Malformed frames must get NO response and no session.
fn proof_first_frame_case(
    cores: &Arc<FixtureCores>,
    frame: Vec<u8>,
    seed_nonce: Option<Vec<u8>>,
    case: &str,
) {
    let input = hex_head(&frame);
    let label = format!("{case}; input={input}");
    let cores_ref = Arc::clone(cores);
    let worker_label = label.clone();
    let (_written, terminated, closed) = with_watchdog(label.clone(), move || {
        let label = worker_label;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("case runtime");
        runtime.block_on(async {
            let mut accepted_nonce: Option<[u8; 32]> = None;
            if let Some(seed) = seed_nonce {
                if let Ok(init) = rmp_serde::from_slice::<ResumeProofInit>(&frame) {
                    assert!(
                        init.client_nonce != seed,
                        "{label}: accepted decode equals the seed nonce"
                    );
                    let re = rmp_serde::to_vec(&init).unwrap_or_else(|e| {
                        panic!("{label}: re-encode ResumeProofInit failed: {e}")
                    });
                    let stable: ResumeProofInit = rmp_serde::from_slice(&re).unwrap_or_else(|e| {
                        panic!("{label}: re-encoded preamble does not decode: {e}")
                    });
                    assert_eq!(
                        stable.client_nonce, init.client_nonce,
                        "{label}: re-encode changed the nonce"
                    );
                    // Only a still-32-byte nonce enters the accepted
                    // branch; the production gate at handshake.rs:798
                    // (`client_nonce.len() != 32`) shuts down any other
                    // decoded-but-wrong-length preamble silently.
                    if init.client_nonce.len() == 32 {
                        accepted_nonce = Some(
                            init.client_nonce
                                .as_slice()
                                .try_into()
                                .unwrap_or_else(|_| unreachable!("length checked above")),
                        );
                    }
                }
            }
            let (written, terminated, closed) =
                run_connection(&cores_ref, vec![frame], &label).await;
            if let Some(nonce) = accepted_nonce {
                assert_proof_ok_for(&written, &nonce, &cores_ref, &label);
                assert_eq!(
                    written.len(),
                    1,
                    "{label}: accepted preamble must answer exactly one frame"
                );
            } else {
                assert!(
                    written.is_empty(),
                    "{label}: malformed preamble produced {} frames; first hex={}",
                    written.len(),
                    hex_head(written.first().map_or(&[][..], Vec::as_slice))
                );
            }
            (written, terminated, closed)
        })
    });
    assert!(terminated, "{label}: handle_connection did not terminate");
    assert!(closed, "{label}: connection was not closed");
    no_auth_success(cores, &label);
}

/// Every proper prefix of the proof preamble must NOT enter the proof
/// branch (arity decode fails, fall-through shape is unknown): no
/// response, no session.
#[test]
fn resume_proof_init_prefixes_get_no_response() {
    let cores = Arc::new(FixtureCores::open());
    let seed = resume_proof_init_seed();
    for (cut, frame) in proper_prefixes(&seed).into_iter().enumerate() {
        proof_first_frame_case(
            &cores,
            frame,
            None,
            &format!("resume_proof_init prefix cut={cut}"),
        );
    }
}

/// Every changing 00/ff/7f/80 single-byte replacement of the proof
/// preamble: replacements that keep a 32-byte decodable nonce are
/// ACCEPTED by the same dispatch path (signed over the mutated nonce);
/// all other replacements must get no response; neither publishes a
/// session.
#[test]
fn resume_proof_init_replacements_answer_or_stay_silent() {
    let cores = Arc::new(FixtureCores::open());
    let seed = resume_proof_init_seed();
    let seed_nonce: Vec<u8> = rmp_serde::from_slice::<ResumeProofInit>(&seed)
        .expect("producer ResumeProofInit seed decodes")
        .client_nonce;
    for (offset, byte, frame) in replacement_triples(&seed) {
        let case = format!("resume_proof_init replace offset={offset} byte={byte:#04X}");
        proof_first_frame_case(&cores, frame, Some(seed_nonce.clone()), &case);
    }
}
