//! Tests for the REST session verifier over real stores.

use std::sync::Arc;

use shamir_connect::common::credential::HolderSigner;
use shamir_connect::common::handle::SessionHandle;
use shamir_connect::common::kdf_params::KdfParams;
use shamir_connect::common::scram::DerivedKeys;
use shamir_connect::common::transcript::SessionBindingProfile;
use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_connect::server::family::snapshot::{NewFamily, OpenedFamily};
use shamir_connect::server::family::store::SessionFamilyStore;
use shamir_connect::server::rest_nonce::store::RestNonceStore;
use shamir_connect::server::rest_nonce::transcript::{
    build_rest_request_proof_transcript, RestRequestProofFields,
};
use shamir_connect::server::user_record::UserRecord;
use shamir_transport_http::{
    RestRequestPresentation, RestSessionVerifier, RestVerifyError, VerifiedRestSession,
};
use zeroize::Zeroizing;

use super::super::RestSessionVerifierImpl;

const NOW: u64 = 1_000_000;
const AUTHORITY: &str = "localhost:8443";
const AUDIENCE: &str = "rest:localhost:8443";
const PASSWORD: &[u8] = b"correct horse";
const SIGNER_KEY: [u8; 32] = [0x5c; 32];

struct Fixture {
    families: Arc<SessionFamilyStore>,
    nonces: Arc<RestNonceStore>,
    user_dir: Arc<crate::user_directory::FjallUserDirectory>,
    opened: OpenedFamily,
    verifier: RestSessionVerifierImpl,
    _dir: tempfile::TempDir,
}

fn kdf() -> KdfParams {
    KdfParams {
        memory_kb: 19_456,
        time: 2,
        parallelism: 1,
        argon2_version: 0x13,
    }
}

fn build() -> Fixture {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let user_dir = Arc::new(
        crate::user_directory::FjallUserDirectory::open(dir.path().join("users"))
            .expect("open user dir"),
    );
    let derived = DerivedKeys::derive(PASSWORD, &[0x42u8; 16], &kdf()).expect("derive scram keys");
    user_dir
        .insert_with_scope(
            "alice".to_string(),
            UserRecord {
                salt: [0x42u8; 16],
                stored_key: derived.stored_key,
                server_key: derived.server_key,
                kdf_params: kdf(),
                tickets_invalid_before_ns: 0,
            },
            None,
        )
        .expect("insert user");
    let mut state = None;
    for (_, candidate) in user_dir.list_all().expect("list users") {
        if candidate.username == "alice" {
            state = Some(candidate);
        }
    }
    let state = state.expect("alice in directory");
    let signer = HolderSigner::Mac(Zeroizing::new(SIGNER_KEY));
    let families = Arc::new(SessionFamilyStore::new());
    let opened = families
        .open_family(
            NewFamily {
                user_id: state.user_id,
                credential_id: String::new(),
                credential_epoch: state.credential_epoch,
                audience: AUDIENCE.to_owned(),
                origin: None,
                binding: SessionBindingProfile::new(
                    "tcp".to_owned(),
                    TransportKind::Tcp,
                    BindingMode::TlsExporter,
                    [0u8; 32],
                ),
                holder: signer.verifying(),
            },
            NOW,
        )
        .expect("open family");
    let nonces = Arc::new(RestNonceStore::new());
    let verifier = RestSessionVerifierImpl::new(
        Arc::clone(&families),
        Arc::clone(&nonces),
        Arc::clone(&user_dir),
        AUTHORITY.to_owned(),
        AUDIENCE.to_owned(),
    );
    Fixture {
        families,
        nonces,
        user_dir,
        opened,
        verifier,
        _dir: dir,
    }
}

/// Issue a nonce and sign a fresh presentation over the fixed body digest.
fn presentation(
    fixture: &Fixture,
    authority: &str,
    audience: &str,
    body_sha256: [u8; 32],
) -> RestRequestPresentation {
    let snapshot = fixture
        .families
        .snapshot_for_handle(&fixture.opened.handle)
        .expect("live family");
    let nonce = fixture
        .nonces
        .issue(&fixture.families, &fixture.opened.handle, AUDIENCE, NOW)
        .expect("issue nonce");
    let fields = RestRequestProofFields {
        handle_digest: snapshot.handle_digest,
        generation: snapshot.generation.as_u64(),
        generation_nonce: *snapshot.generation_nonce.as_bytes(),
        request_nonce: *nonce.as_bytes(),
        audience: audience.to_owned(),
        authority: authority.to_owned(),
        method: "POST".to_owned(),
        path: "/shamir/v1/request".to_owned(),
        content_type: "application/msgpack".to_owned(),
        request_id: 7,
        body_sha256,
    };
    let signer = HolderSigner::Mac(Zeroizing::new(SIGNER_KEY));
    let proof = signer.prove(&build_rest_request_proof_transcript(&fields));
    RestRequestPresentation {
        handle: fixture.opened.handle,
        nonce,
        proof,
        request_id: 7,
        method: "POST".to_owned(),
        path: "/shamir/v1/request".to_owned(),
        authority: authority.to_owned(),
        audience: audience.to_owned(),
        content_type: "application/msgpack".to_owned(),
        body_sha256,
        body_len: 1,
    }
}

fn block_on<F: std::future::Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime")
        .block_on(future)
}

fn verify(
    fixture: &Fixture,
    request: RestRequestPresentation,
) -> Result<VerifiedRestSession, RestVerifyError> {
    block_on(RestSessionVerifier::verify(&fixture.verifier, request, NOW))
}

#[test]
fn valid_request_verifies_and_returns_session() {
    let fixture = build();
    let request = presentation(&fixture, AUTHORITY, AUDIENCE, [0xab; 32]);
    let session = verify(&fixture, request).expect("verify ok");
    let snapshot = fixture
        .families
        .snapshot_for_handle(&fixture.opened.handle)
        .expect("live family");
    assert_eq!(session.user_id, snapshot.user_id);
    assert_eq!(session.audience, AUDIENCE);
}

#[test]
fn replayed_nonce_is_rejected() {
    let fixture = build();
    let request = presentation(&fixture, AUTHORITY, AUDIENCE, [0xab; 32]);
    verify(&fixture, request.clone()).expect("first use ok");
    // The SAME nonce bytes as the first use, freshly re-signed: the nonce
    // must be single-use regardless of a valid proof.
    let replayed = {
        let snapshot = fixture
            .families
            .snapshot_for_handle(&fixture.opened.handle)
            .expect("live family");
        let fields = RestRequestProofFields {
            handle_digest: snapshot.handle_digest,
            generation: snapshot.generation.as_u64(),
            generation_nonce: *snapshot.generation_nonce.as_bytes(),
            request_nonce: *request.nonce.as_bytes(),
            audience: AUDIENCE.to_owned(),
            authority: AUTHORITY.to_owned(),
            method: "POST".to_owned(),
            path: "/shamir/v1/request".to_owned(),
            content_type: "application/msgpack".to_owned(),
            request_id: 7,
            body_sha256: [0xab; 32],
        };
        let signer = HolderSigner::Mac(Zeroizing::new(SIGNER_KEY));
        RestRequestPresentation {
            handle: fixture.opened.handle,
            nonce: request.nonce,
            proof: signer.prove(&build_rest_request_proof_transcript(&fields)),
            request_id: 7,
            method: "POST".to_owned(),
            path: "/shamir/v1/request".to_owned(),
            authority: AUTHORITY.to_owned(),
            audience: AUDIENCE.to_owned(),
            content_type: "application/msgpack".to_owned(),
            body_sha256: [0xab; 32],
            body_len: 1,
        }
    };
    assert_eq!(
        verify(&fixture, replayed),
        Err(RestVerifyError::Unauthorized)
    );
}

#[test]
fn mismatched_body_digest_is_rejected() {
    let fixture = build();
    // Proof signs [0xab; 32]; the presentation claims [0xcd; 32].
    let mut request = presentation(&fixture, AUTHORITY, AUDIENCE, [0xab; 32]);
    request.body_sha256 = [0xcd; 32];
    assert_eq!(
        verify(&fixture, request),
        Err(RestVerifyError::Unauthorized)
    );
}

#[test]
fn wrong_audience_is_rejected() {
    let fixture = build();
    let request = presentation(&fixture, AUTHORITY, "rest:other.example:8443", [0xab; 32]);
    assert_eq!(
        verify(&fixture, request),
        Err(RestVerifyError::Unauthorized)
    );
}

#[test]
fn wrong_authority_is_rejected() {
    let fixture = build();
    let request = presentation(&fixture, "other.example:8443", AUDIENCE, [0xab; 32]);
    assert_eq!(
        verify(&fixture, request),
        Err(RestVerifyError::Unauthorized)
    );
}

#[test]
fn unknown_handle_is_rejected() {
    let fixture = build();
    let request = RestRequestPresentation {
        handle: SessionHandle::from_bytes([0x77; 32]),
        nonce: shamir_connect::server::rest_nonce::nonce::RestNonce::from_bytes([0x11; 32]),
        proof: HolderSigner::Mac(Zeroizing::new(SIGNER_KEY)).prove(&[0u8; 8]),
        request_id: 7,
        method: "POST".to_owned(),
        path: "/shamir/v1/request".to_owned(),
        authority: AUTHORITY.to_owned(),
        audience: AUDIENCE.to_owned(),
        content_type: "application/msgpack".to_owned(),
        body_sha256: [0xab; 32],
        body_len: 1,
    };
    assert_eq!(
        verify(&fixture, request),
        Err(RestVerifyError::Unauthorized)
    );
}

#[test]
fn quarantined_credentials_are_rejected() {
    let fixture = build();
    fixture
        .user_dir
        .quarantine_all_credentials("test", NOW)
        .expect("quarantine");
    let request = presentation(&fixture, AUTHORITY, AUDIENCE, [0xab; 32]);
    assert_eq!(
        verify(&fixture, request),
        Err(RestVerifyError::Unauthorized)
    );
}

#[test]
fn revoked_family_is_rejected() {
    let fixture = build();
    assert!(fixture
        .families
        .revoke_family(&fixture.opened.internal_identity));
    assert!(fixture
        .nonces
        .issue(&fixture.families, &fixture.opened.handle, AUDIENCE, NOW)
        .is_err());
}
