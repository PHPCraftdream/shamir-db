//! Hostile trailing-byte tests for the STRICT-DECODERS (#2203) handshake /
//! resume decoder sites in `handshake.rs` and `session/scram/resume.rs`.
//!
//! Every case here drives the ACTUAL production decoder path —
//! `handle_connection` (AuthInit first frame at `handshake.rs:165`, the
//! optional `ResumeProofInit` sniff at `handshake.rs:797`, the
//! `ResumeInit` sniff at `handshake.rs:827`, the `ClientProof` second
//! frame at `handshake.rs:302`) or `run_resume` (`session/scram/resume.rs:37`)
//! — over the shared dispatch fixture with a PRODUCER-encoded valid frame
//! (`rmp_serde::to_vec_named` / `to_vec` over the crate's own wire DTOs)
//! plus exactly one appended byte. The appended byte makes the frame a
//! trailing-byte frame: the strict decoder must refuse it, and a
//! malformed/trailing resume or proof preamble must never be treated as
//! a valid resume or proof preamble.
//!
//! The "unmodified valid frame is still accepted" side of each site is
//! proven either by an EXISTING test in the exact fixture/site —
//! `control_valid_auth_init_emits_challenge`
//! (`dispatch_hostile_tests.rs:259`) for the AuthInit site,
//! `resume_proof_init_valid_control_observes_proof_ok`
//! (`dispatch_hostile_tests.rs:791`) for the proof-preamble sniff — by
//! the direct [`decode_strict`] oracle in
//! [`strict_helper_accepts_unmodified_producer_frames`], the explicit
//! valid-resume-through-`handle_connection` control here for the
//! `ResumeInit` sniff site, or — for the `ClientProof` site — the new
//! [`client_proof_valid_control_succeeds_with_auth_ok_and_session`]
//! control: a cryptographically VALID proof (real `DerivedKeys` over the
//! fixture user record, `AuthMessage` rebuilt from the observed producer
//! `Challenge`) through `handle_connection` is answered by an `AuthOk`
//! frame and publishes exactly one session with an `auth_success` audit
//! entry, while the SAME valid proof with one appended byte is refused
//! before any auth success or session exists.

use std::sync::Arc;

use shamir_connect::common::auth_message::{AuthMessage, AuthMessageInputs};
use shamir_connect::common::kdf_params::KdfParams;
use shamir_connect::common::scram::{build_client_proof, DerivedKeys};
use shamir_connect::common::time::UnixNanos;
use shamir_connect::common::types::{ProtocolVersion, TransportKind};
use shamir_connect::common::username::NormalizedUsername;
use shamir_connect::server::resume::issue_initial_ticket;

use crate::connection::handle_connection;
use crate::connection::strict_decode::{decode_strict, is_resume_init_frame};
use crate::connection::wire::{
    AuthInit, AuthOk, ChallengeV2, ClientProof, ResumeInit, ResumeOkWire, ResumeProofInit,
};

use super::dispatch_fixture::{
    auth_init_seed, duplex, hex_head, peer_addr, resume_init_seed, with_watchdog, FixtureCores,
    CASE_BUDGET, FIXTURE_BINDING, FIXTURE_EXPORTER, TICKET_KEY,
};

/// Hour in nanoseconds (matches the production ticket TTL constant).
const HOUR_NS: u64 = 3_600_000_000_000;

/// Fresh, currently-valid resumption ticket for `alice` (production
/// issuer, fixture keys — same call the handshake uses).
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

/// Producer seed for the second handshake frame (crate's own packed
/// `wire::ClientProof` encoder, the encoding the production site decodes).
/// This is the per-site DIRECT valid-frame helper: structurally valid,
/// cryptographically arbitrary (never verifies).
fn client_proof_seed() -> Vec<u8> {
    rmp_serde::to_vec(&ClientProof {
        client_proof: vec![9u8; 32],
    })
    .expect("encode ClientProof seed")
}

/// Producer seed for the optional resume identity-proof preamble (crate's
/// own packed `ResumeProofInit` encoder, the 1-field positional shape the
/// production sniff decodes).
fn resume_proof_init_seed() -> Vec<u8> {
    rmp_serde::to_vec(&ResumeProofInit {
        client_nonce: vec![7u8; 32],
    })
    .expect("encode ResumeProofInit seed")
}

/// Drive one connection with `frames`, then close the peer inbound and
/// collect every frame the server wrote until the task terminates. The
/// exporter is the fixture exporter, matching the tickets issued by
/// [`fresh_ticket`].
async fn run_conn(
    cores: &Arc<FixtureCores>,
    frames: Vec<Vec<u8>>,
    case: &str,
) -> (Vec<Vec<u8>>, bool, bool) {
    let (framer, mut peer) = duplex();
    let task = tokio::spawn(handle_connection(
        cores.connection(),
        peer_addr(),
        framer,
        FIXTURE_EXPORTER,
    ));
    for frame in frames {
        peer.send_frame(frame, case);
    }
    peer.close_inbound();
    let terminated = tokio::time::timeout(CASE_BUDGET, task)
        .await
        .map(|joined| joined.is_ok())
        .unwrap_or(false);
    let mut written = Vec::new();
    while let Ok(frame) = peer.try_recv_frame() {
        written.push(frame);
    }
    let closed = peer.is_closed();
    (written, terminated, closed)
}

/// Cryptographically valid `client_proof` producer frame for the EXACT
/// observed producer `challenge` (crate's own packed `wire::ClientProof`
/// encoder): rebuilds the canonical `auth_message` from the challenge's
/// salt / server_nonce / KDF params plus the fixture connection inputs
/// (username `alice`, client_nonce `[7u8; 32]` matching
/// [`auth_init_seed`], TCP transport, `FIXTURE_BINDING`, and the exporter
/// input required by `AuthMessage` (`[0u8; 32]` for `TlsNoExport`), then derives
/// the proof from the REAL `DerivedKeys` returned by
/// `FixtureCores::open_with_stored_key`. The server verifies this proof
/// against the very stored key it issued the challenge for.
fn valid_client_proof_seed(derived: &DerivedKeys, challenge: &ChallengeV2) -> Vec<u8> {
    let salt: [u8; 16] = challenge
        .salt
        .as_slice()
        .try_into()
        .expect("challenge salt is 16 bytes");
    let server_nonce: [u8; 32] = challenge
        .server_nonce
        .as_slice()
        .try_into()
        .expect("challenge server_nonce is 32 bytes");
    let am = AuthMessage::build(AuthMessageInputs {
        username: &NormalizedUsername::from_raw("alice").expect("normalize fixture user"),
        client_nonce: &[7u8; 32],
        server_nonce: &server_nonce,
        salt: &salt,
        kdf_params: KdfParams {
            memory_kb: challenge.memory_kb,
            time: challenge.time,
            parallelism: challenge.parallelism,
            argon2_version: challenge.argon2_version,
        },
        transport_kind: TransportKind::Tcp,
        binding_mode: FIXTURE_BINDING,
        tls_exporter_or_zeros: &FIXTURE_EXPORTER,
        supported_version: ProtocolVersion(2),
    })
    .expect("build fixture auth_message");
    let proof = build_client_proof(&derived.client_key, &derived.stored_key, &am);
    rmp_serde::to_vec(&ClientProof {
        client_proof: proof.to_vec(),
    })
    .expect("encode valid ClientProof seed")
}

/// Two-phase dispatch run for the `ClientProof` site: drive one
/// connection with `first` (a valid `auth_init`), await the server's
/// `Challenge`, hand it to `proof_of` to produce the second frame, send
/// it, then close the peer inbound and collect every frame the server
/// wrote afterwards. Returns `(post-proof frames, terminated, closed)`.
async fn run_conn_two_phase(
    cores: &Arc<FixtureCores>,
    first: Vec<u8>,
    proof_of: impl FnOnce(&ChallengeV2) -> Vec<u8>,
    case: &str,
) -> (Vec<Vec<u8>>, bool, bool) {
    let (framer, mut peer) = duplex();
    let task = tokio::spawn(handle_connection(
        cores.connection(),
        peer_addr(),
        framer,
        FIXTURE_EXPORTER,
    ));
    peer.send_frame(first, case);
    let ch_frame = peer.recv_frame(case).await;
    let challenge: ChallengeV2 = rmp_serde::from_slice(&ch_frame)
        .unwrap_or_else(|e| panic!("{case}: first response is not a Challenge: {e}"));
    peer.send_frame(proof_of(&challenge), case);
    peer.close_inbound();
    let terminated = tokio::time::timeout(CASE_BUDGET, task)
        .await
        .map(|joined| joined.is_ok())
        .unwrap_or(false);
    let mut written = Vec::new();
    while let Ok(frame) = peer.try_recv_frame() {
        written.push(frame);
    }
    let closed = peer.is_closed();
    (written, terminated, closed)
}

fn no_auth_success_no_session(cores: &Arc<FixtureCores>, case: &str) {
    assert!(
        !cores
            .appender
            .event_names()
            .contains(&"auth_success".to_owned()),
        "{case}: refusal left an auth_success audit entry"
    );
    assert!(
        cores.session_store.is_empty(),
        "{case}: refusal published a session"
    );
}

/// AuthInit first-frame site (`handshake.rs:165`): a producer-encoded
/// valid `auth_init` with ONE appended byte must be refused by the strict
/// decoder — no challenge, closed connection, no session, no
/// `auth_success`. The unmodified valid frame's acceptance in the exact
/// fixture/site is the existing `control_valid_auth_init_emits_challenge`
/// (`dispatch_hostile_tests.rs:259`).
#[test]
fn trailing_byte_auth_init_first_frame_refused() {
    let cores = Arc::new(FixtureCores::open());
    let mut frame = auth_init_seed("alice");
    frame.push(0x01);
    let input = hex_head(&frame);
    let case = format!("auth_init trailing byte; input={input}");
    let cores_ref = Arc::clone(&cores);
    let case_label = case.clone();
    let (written, terminated, closed) = with_watchdog(case_label.clone(), move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("case runtime");
        runtime.block_on(run_conn(&cores_ref, vec![frame], &case_label))
    });
    assert!(terminated, "{case}: handle_connection did not terminate");
    assert!(closed, "{case}: connection was not closed after refusal");
    assert!(
        written.is_empty(),
        "{case}: trailing-byte auth_init produced {} frames; first hex={}",
        written.len(),
        hex_head(written.first().map_or(&[][..], Vec::as_slice))
    );
    no_auth_success_no_session(&cores, &case);
}

/// ClientProof second-frame site (`handshake.rs:302`): after a valid
/// producer `auth_init` and its genuine challenge, a producer-encoded
/// CRYPTOGRAPHICALLY VALID `client_proof` (real stored-key derivation,
/// `auth_message` rebuilt from the observed challenge) with ONE appended
/// byte must be refused by the strict decoder — the connection closes
/// with no session and no `auth_success`. The appended byte is therefore
/// the SOLE reason for the refusal: the paired control
/// [`client_proof_valid_control_succeeds_with_auth_ok_and_session`] sends
/// the identical unmodified valid proof through the SAME
/// `handle_connection` and observes `AuthOk` + session + `auth_success`.
#[test]
fn trailing_byte_client_proof_refused_after_challenge() {
    let (cores, derived) = FixtureCores::open_with_stored_key();
    let cores = Arc::new(cores);
    let input_hint = "valid proof + one appended byte (built from the observed challenge)";
    let case = format!("client_proof trailing byte; input={input_hint}");
    let cores_ref = Arc::clone(&cores);
    let case_label = case.clone();
    let (written, terminated, closed) = with_watchdog(case_label.clone(), move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("case runtime");
        runtime.block_on(run_conn_two_phase(
            &cores_ref,
            auth_init_seed("alice"),
            |challenge| {
                let mut proof = valid_client_proof_seed(&derived, challenge);
                proof.push(0x01);
                proof
            },
            &case_label,
        ))
    });
    assert!(terminated, "{case}: handle_connection did not terminate");
    assert!(closed, "{case}: connection was not closed after refusal");
    assert!(
        written.is_empty(),
        "{case}: trailing-byte valid proof produced {} frames after the challenge; first hex={}",
        written.len(),
        hex_head(written.first().map_or(&[][..], Vec::as_slice))
    );
    no_auth_success_no_session(&cores, &case);
}

/// Control for the `ClientProof` second-frame site: the IDENTICAL valid
/// `auth_init` + cryptographically valid proof (same derivation, NO
/// appended byte) through the SAME `handle_connection` succeeds — the
/// server answers with exactly one `AuthOk` frame, publishes exactly one
/// session, and emits `auth_success` — proving the trailing-byte refusal
/// above is caused solely by the appended byte.
#[test]
fn client_proof_valid_control_succeeds_with_auth_ok_and_session() {
    let (cores, derived) = FixtureCores::open_with_stored_key();
    let cores = Arc::new(cores);
    let case = "client_proof valid control through dispatch".to_owned();
    let cores_ref = Arc::clone(&cores);
    let case_label = case.clone();
    let (written, terminated, closed) = with_watchdog(case_label.clone(), move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("case runtime");
        runtime.block_on(run_conn_two_phase(
            &cores_ref,
            auth_init_seed("alice"),
            |challenge| valid_client_proof_seed(&derived, challenge),
            &case_label,
        ))
    });
    assert!(terminated, "{case}: handle_connection did not terminate");
    assert!(closed, "{case}: connection was not closed");
    assert_eq!(
        written.len(),
        1,
        "{case}: accepted proof must answer exactly one post-challenge frame"
    );
    let ok: AuthOk = rmp_serde::from_slice(&written[0])
        .unwrap_or_else(|e| panic!("{case}: AuthOk frame does not decode: {e}"));
    assert_eq!(
        ok.session_id.len(),
        32,
        "{case}: AuthOk carries the published session id"
    );
    assert_eq!(
        cores.session_store.len(),
        1,
        "{case}: accepted proof must publish exactly one session"
    );
    assert!(
        cores
            .appender
            .event_names()
            .contains(&"auth_success".to_owned()),
        "{case}: accepted proof must emit auth_success"
    );
}

/// Optional `ResumeProofInit` sniff site (`handshake.rs:797`): a
/// producer-encoded proof preamble with ONE appended byte must NOT be
/// treated as a valid proof preamble — no `ResumeProofOkWire`, no
/// response at all, closed connection, no session. The unmodified valid
/// preamble's acceptance in the exact fixture/site is the existing
/// `resume_proof_init_valid_control_observes_proof_ok`
/// (`dispatch_hostile_tests.rs:791`).
#[test]
fn trailing_byte_resume_proof_preamble_gets_no_response() {
    let cores = Arc::new(FixtureCores::open());
    let mut frame = resume_proof_init_seed();
    frame.push(0x01);
    let input = hex_head(&frame);
    let case = format!("resume_proof_init trailing byte; input={input}");
    let cores_ref = Arc::clone(&cores);
    let case_label = case.clone();
    let (written, terminated, closed) = with_watchdog(case_label.clone(), move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("case runtime");
        runtime.block_on(run_conn(&cores_ref, vec![frame], &case_label))
    });
    assert!(terminated, "{case}: handle_connection did not terminate");
    assert!(closed, "{case}: connection was not closed after refusal");
    assert!(
        written.is_empty(),
        "{case}: trailing-byte proof preamble produced {} frames; first hex={}",
        written.len(),
        hex_head(written.first().map_or(&[][..], Vec::as_slice))
    );
    no_auth_success_no_session(&cores, &case);
}

/// `ResumeInit` sniff site (`handshake.rs:827`) and the `run_resume`
/// decode site (`session/scram/resume.rs:37`): a producer-encoded valid
/// resume frame with ONE appended byte must NOT be treated as a valid
/// resume by the strict sniff — no `ResumeOkWire`, closed connection, no
/// session, no `auth_success`. The paired control drives the UNMODIFIED
/// producer resume frame through the SAME `handle_connection` dispatch
/// and must be answered by exactly one `ResumeOkWire` publishing exactly
/// one session, proving the strict sniff still accepts the valid frame.
#[test]
fn trailing_byte_resume_preamble_refused_valid_control_accepted() {
    let cores = Arc::new(FixtureCores::open());
    // Hostile: valid producer resume frame + one appended byte.
    let mut trailing = resume_init_seed(fresh_ticket(&cores));
    trailing.push(0x01);
    let input = hex_head(&trailing);
    let case = format!("resume_init trailing byte; input={input}");
    let cores_ref = Arc::clone(&cores);
    let case_label = case.clone();
    let (written, terminated, closed) = with_watchdog(case_label.clone(), move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("case runtime");
        runtime.block_on(run_conn(&cores_ref, vec![trailing], &case_label))
    });
    assert!(terminated, "{case}: handle_connection did not terminate");
    assert!(closed, "{case}: connection was not closed after refusal");
    assert!(
        written.is_empty(),
        "{case}: trailing-byte resume preamble produced {} frames; first hex={}",
        written.len(),
        hex_head(written.first().map_or(&[][..], Vec::as_slice))
    );
    no_auth_success_no_session(&cores, &case);

    // Control: the UNMODIFIED producer resume frame through the same
    // dispatch (fresh cores — the hostile refusal consumed nothing, but a
    // separate store keeps the acceptance assertion exact).
    let cores = Arc::new(FixtureCores::open());
    let frame = resume_init_seed(fresh_ticket(&cores));
    let input = hex_head(&frame);
    let case = format!("resume_init valid control through dispatch; input={input}");
    let cores_ref = Arc::clone(&cores);
    let case_label = case.clone();
    let (written, terminated, closed) = with_watchdog(case_label.clone(), move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("case runtime");
        runtime.block_on(run_conn(&cores_ref, vec![frame], &case_label))
    });
    assert!(terminated, "{case}: handle_connection did not terminate");
    assert!(closed, "{case}: connection was not closed");
    assert_eq!(
        written.len(),
        1,
        "{case}: accepted resume must answer exactly one frame"
    );
    let ok: ResumeOkWire = rmp_serde::from_slice(&written[0])
        .unwrap_or_else(|e| panic!("{case}: resume ok frame does not decode: {e}"));
    assert_eq!(
        cores.session_store.len(),
        1,
        "{case}: accepted resume must publish exactly one session"
    );
    assert_eq!(
        ok.session_id.len(),
        32,
        "{case}: ResumeOkWire carries the published session id"
    );
    assert!(
        !cores
            .appender
            .event_names()
            .contains(&"auth_success".to_owned()),
        "{case}: resume fast-path must not emit auth_success"
    );
}

/// Direct oracle over the ONE generic strict decode helper every
/// production site calls (`decode_strict`): for each decoder-site DTO the
/// unmodified producer frame decodes and the same frame with one appended
/// byte is refused. This supplies the decode-acceptance side for the
/// `ClientProof` site, whose wire behaviour cannot distinguish a decoded
/// proof from a cryptographically failed one.
#[test]
fn strict_helper_accepts_unmodified_producer_frames() {
    let auth_init = auth_init_seed("alice");
    let client_proof = client_proof_seed();
    let proof_init = resume_proof_init_seed();
    let cores = Arc::new(FixtureCores::open());
    let resume_init = resume_init_seed(fresh_ticket(&cores));
    for (site, frame) in [
        ("auth_init", auth_init),
        ("client_proof", client_proof),
        ("resume_proof_init", proof_init),
        ("resume_init", resume_init),
    ] {
        let site_decode_ok = match site {
            "auth_init" => matches!(
                decode_strict::<AuthInit>(&frame),
                Ok(ref v) if v.client_nonce.len() == 32
            ),
            "client_proof" => matches!(
                decode_strict::<ClientProof>(&frame),
                Ok(ref v) if v.client_proof.len() == 32
            ),
            "resume_proof_init" => decode_strict::<ResumeProofInit>(&frame).is_ok(),
            _ => decode_strict::<ResumeInit>(&frame).is_ok(),
        };
        assert!(
            site_decode_ok,
            "{site}: unmodified producer frame must decode strictly"
        );
        let mut trailing = frame.clone();
        trailing.push(0x01);
        assert!(
            decode_strict::<AuthInit>(&trailing).is_err()
                && decode_strict::<ClientProof>(&trailing).is_err()
                && decode_strict::<ResumeProofInit>(&trailing).is_err()
                && decode_strict::<ResumeInit>(&trailing).is_err(),
            "{site}: appended byte must be refused as trailing bytes"
        );
    }
}

/// Regression for the `ResumeInit` SNIFF itself, through the exact
/// production decision helper `is_resume_init_frame`
/// (`token_ws/strict_decode.rs`) that `handshake.rs:828` now calls: the
/// canonical producer resume frame must still classify as resume, and the
/// same frame with ONE appended byte must NOT. MUTATION SENSITIVITY: if
/// the helper alone is reverted to a lenient `rmp_serde::from_slice`
/// (which silently ignores appended bytes) while `run_resume` stays
/// strict, the FIRST assertion here fails — the sniff would route a
/// trailing-byte frame into the resume path.
///
/// Observability limitation: this pins the helper's boolean decision, NOT
/// the dispatch timing/padding of `handle_connection`; `run_resume`'s own
/// strictness at the second decode site is separately proven by
/// `trailing_byte_run_resume_decode_refusal_valid_control_accepted` in
/// `resume_hostile_tests.rs`.
#[test]
fn resume_init_sniff_helper_refuses_trailing_byte() {
    let cores = Arc::new(FixtureCores::open());
    let frame = resume_init_seed(fresh_ticket(&cores));
    let mut trailing = frame.clone();
    trailing.push(0x01);
    assert!(
        !is_resume_init_frame(&trailing),
        "resume sniff: trailing-byte frame must not classify as resume; input={}",
        hex_head(&trailing)
    );
    assert!(
        is_resume_init_frame(&frame),
        "resume sniff: unchanged frame must still classify as resume; input={}",
        hex_head(&frame)
    );
}
