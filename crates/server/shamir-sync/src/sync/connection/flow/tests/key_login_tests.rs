//! Key-login flow tests: happy path with a request round trip, unknown
//! kid, wrong audience and revoked-key attempts.

use std::sync::{Arc, Mutex};

use shamir_connect::common::crypto::Ed25519Keypair;
use shamir_connect::frames::key_login::KeyLoginChallengeFrame;
use shamir_connect::frames::session::SessionFrame;

use super::support;
use super::support::{
    duplex, enroll_key, expect_close, expect_response, key_login_hello_frame,
    key_login_proofs_frame, recv_frame, request_frame, EchoHandler, FixtureCores, PeerHandle,
    CREDENTIAL_SEED, SESSION_SEED,
};

/// Spawn a connection over the fixture duplex.
async fn spawn_conn(cores: &FixtureCores, seen: Arc<Mutex<Vec<Vec<u8>>>>) -> PeerHandle {
    let ctx = cores.connection(Arc::new(EchoHandler::new(seen)));
    let (framer, peer) = duplex();
    let _join = FixtureCores::spawn(ctx, framer);
    peer
}

#[tokio::test]
async fn key_login_happy_path_and_request() {
    let cores = FixtureCores::open();
    let credential = Ed25519Keypair::from_seed(&CREDENTIAL_SEED);
    let kid = enroll_key(&cores, &credential.public_bytes());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let mut peer = spawn_conn(&cores, Arc::clone(&seen)).await;
    let grant = support::key_login(&mut peer, &kid, CREDENTIAL_SEED, SESSION_SEED).await;
    let body = vec![0xbe, 0xef];
    peer.send_frame(request_frame(&grant.grant, &grant.holder, 0, 11, &body))
        .await;
    match expect_response(&mut peer).await {
        SessionFrame::Response(response) => {
            assert_eq!(response.request_id, Some(11));
            assert_eq!(response.res, body);
        }
        other => panic!("expected a response frame, got {other:?}"),
    }
    assert_eq!(seen.lock().expect("seen lock").len(), 1);
    assert_eq!(cores.appender.event_names(), ["auth_success"]);
}

#[tokio::test]
async fn unknown_kid_gets_challenge_then_fails() {
    let cores = FixtureCores::open();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let mut peer = spawn_conn(&cores, seen).await;
    peer.send_frame(key_login_hello_frame(
        "missing-kid",
        &SESSION_SEED,
        "shamir-db",
    ))
    .await;
    // The server issues an equal-cost challenge even for unknown kids.
    let challenge =
        KeyLoginChallengeFrame::decode(&recv_frame(&mut peer).await).expect("challenge");
    // Answer with proofs signed by an arbitrary (unregistered) key.
    let proofs = key_login_proofs_frame(
        &challenge,
        "missing-kid",
        &SESSION_SEED,
        &[0x77; 32],
        "shamir-db",
    );
    peer.send_frame(proofs.encode().expect("encode proofs"))
        .await;
    let frames = expect_close(&mut peer).await;
    assert!(
        frames.is_empty(),
        "a failed proof must close without a grant frame"
    );
    assert_eq!(cores.appender.event_names(), ["auth_failed"]);
    assert_eq!(cores.family_store.family_count(), 0);
}

#[tokio::test]
async fn wrong_audience_rejected() {
    let cores = FixtureCores::open();
    let credential = Ed25519Keypair::from_seed(&CREDENTIAL_SEED);
    let kid = enroll_key(&cores, &credential.public_bytes());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let mut peer = spawn_conn(&cores, seen).await;
    peer.send_frame(key_login_hello_frame(&kid, &SESSION_SEED, "other-audience"))
        .await;
    let frames = expect_close(&mut peer).await;
    assert!(
        frames.is_empty(),
        "a wrong audience must be rejected before any challenge"
    );
    assert_eq!(cores.family_store.family_count(), 0);
}

#[tokio::test]
async fn revoked_key_login_rejected() {
    let cores = FixtureCores::open();
    let credential = Ed25519Keypair::from_seed(&CREDENTIAL_SEED);
    let kid = enroll_key(&cores, &credential.public_bytes());
    cores
        .user_dir
        .revoke_auth_key("alice", &kid, "test-actor", 1_500_000)
        .expect("revoke auth key");
    let seen = Arc::new(Mutex::new(Vec::new()));
    let mut peer = spawn_conn(&cores, seen).await;
    peer.send_frame(key_login_hello_frame(&kid, &SESSION_SEED, "shamir-db"))
        .await;
    let challenge =
        KeyLoginChallengeFrame::decode(&recv_frame(&mut peer).await).expect("challenge");
    // Cryptographically valid proofs against the revoked credential.
    let proofs = key_login_proofs_frame(
        &challenge,
        &kid,
        &SESSION_SEED,
        &CREDENTIAL_SEED,
        "shamir-db",
    );
    peer.send_frame(proofs.encode().expect("encode proofs"))
        .await;
    let frames = expect_close(&mut peer).await;
    assert!(
        frames.is_empty(),
        "a revoked key must close without a grant frame"
    );
    assert_eq!(cores.family_store.family_count(), 0);
}
