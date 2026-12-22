//! Tests for the four key-administration wire operations.

use std::sync::Arc;

use shamir_connect::common::credential::HolderSigner;
use shamir_connect::common::crypto::Ed25519Keypair;
use shamir_connect::common::kdf_params::KdfParams;
use shamir_connect::common::scram::DerivedKeys;
use shamir_connect::common::time::{ns, UnixNanos};
use shamir_connect::common::transcript::SessionBindingProfile;
use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_connect::server::admin::UserDirectory;
use shamir_connect::server::argon2_semaphore::Argon2Semaphore;
use shamir_connect::server::family::snapshot::NewFamily;
use shamir_connect::server::family::store::SessionFamilyStore;
use shamir_connect::server::session::{Session, SessionPermissions, SessionStore};
use shamir_connect::server::user_record::UserRecord;
use shamir_query_types::auth::auth_key::AuthKeyAlgorithm;
use shamir_query_types::wire::{DbResponse, WireFaultCode};
use shamir_server_security::auth_keys::auth_key_fingerprint;
use shamir_server_security::user_directory::ScramDerivationGate;
use tempfile::TempDir;
use zeroize::Zeroizing;

use super::super::super::admin::AdminGlue;
use super::super::auth_key_challenges::AuthKeyEnrollmentChallenges;
use super::super::auth_keys::{
    add_auth_key, begin_enrollment, list_auth_keys, revoke_auth_key, KeyAdminContext,
};
use crate::user_directory::FjallUserDirectory;

fn test_kdf() -> KdfParams {
    KdfParams {
        memory_kb: 19_456,
        time: 2,
        parallelism: 1,
        argon2_version: 0x13,
    }
}

struct Env {
    _tmp: TempDir,
    user_dir: Arc<FjallUserDirectory>,
    admin: AdminGlue,
    challenges: AuthKeyEnrollmentChallenges,
    now: u64,
}

fn open_env() -> Env {
    let tmp = TempDir::new().expect("tempdir");
    let user_dir =
        Arc::new(FjallUserDirectory::open(tmp.path().join("users")).expect("open user directory"));
    let kdf = test_kdf();
    let derived = DerivedKeys::derive(b"pw", &[0x42; 16], &kdf).expect("derive scram keys");
    let _alice_id = user_dir
        .insert_with_scope(
            "alice".to_string(),
            UserRecord {
                salt: [0x42; 16],
                stored_key: derived.stored_key,
                server_key: derived.server_key,
                kdf_params: kdf,
                tickets_invalid_before_ns: 0,
            },
            None,
        )
        .expect("insert alice");
    let admin = AdminGlue {
        user_dir: Arc::clone(&user_dir),
        kdf,
        tables_registry: None,
        derivation_gate: Arc::new(ScramDerivationGate::new(Arc::new(
            Argon2Semaphore::with_capacity(1),
        ))),
    };
    Env {
        _tmp: tmp,
        user_dir,
        admin,
        challenges: AuthKeyEnrollmentChallenges::new(),
        now: UnixNanos::try_now().expect("clock").0,
    }
}

/// Insert a second user; returns their directory id.
fn insert_bob(env: &Env) -> [u8; 16] {
    let kdf = test_kdf();
    let derived = DerivedKeys::derive(b"pw", &[0x43; 16], &kdf).expect("derive");
    env.user_dir
        .insert_with_scope(
            "bob".to_string(),
            UserRecord {
                salt: [0x43; 16],
                stored_key: derived.stored_key,
                server_key: derived.server_key,
                kdf_params: kdf,
                tickets_invalid_before_ns: 0,
            },
            None,
        )
        .expect("insert bob")
}

/// Fresh native (Tcp + TlsExporter) session for `user_id` created `now`.
fn fresh_session(env: &Env, user_id: [u8; 16], username: &str, superuser: bool) -> Session {
    let mut session = Session::new(
        user_id,
        username.to_string(),
        SessionPermissions::new(superuser, false, vec![]),
        TransportKind::Tcp,
        BindingMode::TlsExporter,
        [0; 32],
        env.now,
    );
    session.session_id = [0xAA; 32];
    session
}

fn ctx<'a>(env: &'a Env, session: &'a Session) -> KeyAdminContext<'a> {
    KeyAdminContext {
        admin: Some(&env.admin),
        session,
        challenges: &env.challenges,
        family_store: None,
        session_store: None,
    }
}

fn fault_code_of(response: DbResponse) -> WireFaultCode {
    let DbResponse::Error { fault } = response else {
        panic!("expected an Error response");
    };
    fault.code
}

/// Begin an enrollment for `session`'s own account with the given keypair
/// and return (challenge_id, nonce).
fn begin_for(env: &Env, session: &Session, keypair: &Ed25519Keypair) -> (String, Vec<u8>) {
    let public_key = keypair.public_bytes().to_vec();
    let response = begin_enrollment(
        ctx(env, session),
        None,
        AuthKeyAlgorithm::Ed25519,
        public_key,
        "laptop".to_string(),
    );
    let DbResponse::AuthKeyEnrollmentChallenge {
        challenge_id,
        nonce,
        ..
    } = response
    else {
        panic!("expected an enrollment challenge");
    };
    (challenge_id, nonce)
}

#[test]
fn list_is_empty_for_a_fresh_account() {
    let env = open_env();
    let alice_id = env.user_dir.user_id("alice").expect("alice resolves");
    let session = fresh_session(&env, alice_id, "alice", false);
    let DbResponse::AuthKeysListed { keys } = list_auth_keys(ctx(&env, &session), None) else {
        panic!("expected AuthKeysListed");
    };
    assert!(keys.is_empty());
}

#[test]
fn non_superuser_cannot_list_another_user() {
    let env = open_env();
    let alice_id = env.user_dir.user_id("alice").expect("alice resolves");
    insert_bob(&env);
    let session = fresh_session(&env, alice_id, "alice", false);
    assert_eq!(
        fault_code_of(list_auth_keys(ctx(&env, &session), Some("bob".to_string()))),
        WireFaultCode::AccessDenied,
        "existence probe must be refused before the directory lookup"
    );
}

#[test]
fn superuser_can_list_another_user_and_unknown_is_not_found() {
    let env = open_env();
    let alice_id = env.user_dir.user_id("alice").expect("alice resolves");
    insert_bob(&env);
    let session = fresh_session(&env, alice_id, "alice", true);
    let DbResponse::AuthKeysListed { keys } =
        list_auth_keys(ctx(&env, &session), Some("bob".to_string()))
    else {
        panic!("expected AuthKeysListed");
    };
    assert!(keys.is_empty());
    assert_eq!(
        fault_code_of(list_auth_keys(
            ctx(&env, &session),
            Some("carol".to_string())
        )),
        WireFaultCode::NotFound
    );
}

#[test]
fn browser_channel_is_refused_even_for_self() {
    let env = open_env();
    let alice_id = env.user_dir.user_id("alice").expect("alice resolves");
    let session = Session::new(
        alice_id,
        "alice".to_string(),
        SessionPermissions::new(false, false, vec![]),
        TransportKind::WebSocket,
        BindingMode::TlsNoExport,
        [0; 32],
        env.now,
    );
    assert_eq!(
        fault_code_of(list_auth_keys(ctx(&env, &session), None)),
        WireFaultCode::AccessDenied
    );
    assert_eq!(
        fault_code_of(begin_enrollment(
            ctx(&env, &session),
            None,
            AuthKeyAlgorithm::Ed25519,
            vec![0x77; 32],
            "laptop".to_string()
        )),
        WireFaultCode::AccessDenied
    );
    assert_eq!(
        fault_code_of(add_auth_key(
            ctx(&env, &session),
            None,
            "c".to_string(),
            vec![0x77; 32],
            vec![0u8; 64]
        )),
        WireFaultCode::AccessDenied
    );
    assert_eq!(
        fault_code_of(revoke_auth_key(
            ctx(&env, &session),
            None,
            "k-1".to_string()
        )),
        WireFaultCode::AccessDenied
    );
}

#[test]
fn stale_session_is_refused_fresh_is_allowed() {
    let env = open_env();
    let alice_id = env.user_dir.user_id("alice").expect("alice resolves");
    let mut stale = fresh_session(&env, alice_id, "alice", false);
    stale.created_at_ns = env.now.saturating_sub(10 * ns::MINUTE);
    assert_eq!(
        fault_code_of(list_auth_keys(ctx(&env, &stale), None)),
        WireFaultCode::AccessDenied
    );
    let fresh = fresh_session(&env, alice_id, "alice", false);
    let DbResponse::AuthKeysListed { .. } = list_auth_keys(ctx(&env, &fresh), None) else {
        panic!("expected AuthKeysListed");
    };
}

#[test]
fn begin_and_add_happy_path() {
    let env = open_env();
    let alice_id = env.user_dir.user_id("alice").expect("alice resolves");
    let session = fresh_session(&env, alice_id, "alice", false);
    let keypair = Ed25519Keypair::from_seed(&[0x77; 32]);
    let public_key = keypair.public_bytes().to_vec();

    let (challenge_id, nonce) = begin_for(&env, &session, &keypair);
    let signature = keypair.sign(&nonce).to_vec();
    let response = add_auth_key(
        ctx(&env, &session),
        None,
        challenge_id,
        public_key.clone(),
        signature,
    );
    let DbResponse::AuthKeyAdded { key } = response else {
        panic!("expected AuthKeyAdded");
    };
    assert_eq!(
        key.fingerprint,
        auth_key_fingerprint(AuthKeyAlgorithm::Ed25519, &public_key).expect("fingerprint")
    );
    assert_eq!(key.revoked_at_ns, None);
    let keys = env
        .user_dir
        .list_auth_keys_by_user_id(&alice_id)
        .expect("list keys");
    assert_eq!(keys.iter().filter(|k| k.is_active()).count(), 1);
}

#[test]
fn add_with_signature_by_a_different_key_is_refused() {
    let env = open_env();
    let alice_id = env.user_dir.user_id("alice").expect("alice resolves");
    let session = fresh_session(&env, alice_id, "alice", false);
    let keypair = Ed25519Keypair::from_seed(&[0x77; 32]);
    let other = Ed25519Keypair::from_seed(&[0x78; 32]);
    let public_key = keypair.public_bytes().to_vec();
    let (challenge_id, nonce) = begin_for(&env, &session, &keypair);
    let signature = other.sign(&nonce).to_vec();
    let response = add_auth_key(
        ctx(&env, &session),
        None,
        challenge_id,
        public_key,
        signature,
    );
    assert_eq!(fault_code_of(response), WireFaultCode::AccessDenied);
    let keys = env
        .user_dir
        .list_auth_keys_by_user_id(&alice_id)
        .expect("list keys");
    assert!(keys.iter().filter(|k| k.is_active()).count() == 0);
}

#[test]
fn add_with_mismatched_public_key_conflicts() {
    let env = open_env();
    let alice_id = env.user_dir.user_id("alice").expect("alice resolves");
    let session = fresh_session(&env, alice_id, "alice", false);
    let keypair = Ed25519Keypair::from_seed(&[0x77; 32]);
    let (challenge_id, nonce) = begin_for(&env, &session, &keypair);
    let other = Ed25519Keypair::from_seed(&[0x78; 32]);
    let signature = keypair.sign(&nonce).to_vec();
    let response = add_auth_key(
        ctx(&env, &session),
        None,
        challenge_id,
        other.public_bytes().to_vec(),
        signature,
    );
    assert_eq!(fault_code_of(response), WireFaultCode::ConflictingBinding);
}

#[test]
fn reused_challenge_id_is_refused_and_enrolls_no_second_key() {
    let env = open_env();
    let alice_id = env.user_dir.user_id("alice").expect("alice resolves");
    let session = fresh_session(&env, alice_id, "alice", false);
    let keypair = Ed25519Keypair::from_seed(&[0x77; 32]);
    let public_key = keypair.public_bytes().to_vec();
    let (challenge_id, nonce) = begin_for(&env, &session, &keypair);
    let signature = keypair.sign(&nonce).to_vec();
    let first = add_auth_key(
        ctx(&env, &session),
        None,
        challenge_id.clone(),
        public_key.clone(),
        signature.clone(),
    );
    assert!(matches!(first, DbResponse::AuthKeyAdded { .. }));
    let second = add_auth_key(
        ctx(&env, &session),
        None,
        challenge_id,
        public_key,
        signature,
    );
    assert_eq!(fault_code_of(second), WireFaultCode::Validation);
    let keys = env
        .user_dir
        .list_auth_keys_by_user_id(&alice_id)
        .expect("list keys");
    assert_eq!(keys.iter().filter(|k| k.is_active()).count(), 1);
}

#[test]
fn challenge_bound_to_the_approving_session() {
    let env = open_env();
    let alice_id = env.user_dir.user_id("alice").expect("alice resolves");
    let session = fresh_session(&env, alice_id, "alice", false);
    let keypair = Ed25519Keypair::from_seed(&[0x77; 32]);
    let (challenge_id, nonce) = begin_for(&env, &session, &keypair);
    let signature = keypair.sign(&nonce).to_vec();
    let mut other_session = fresh_session(&env, alice_id, "alice", false);
    other_session.session_id = [0x99; 32];
    let response = add_auth_key(
        ctx(&env, &other_session),
        None,
        challenge_id,
        keypair.public_bytes().to_vec(),
        signature,
    );
    assert_eq!(fault_code_of(response), WireFaultCode::ConflictingBinding);
}

#[test]
fn challenge_from_another_store_instance_is_refused() {
    // Cross-instance replay is caught at consumption (the foreign store
    // does not know the id); the instance-binding check itself is covered
    // in `auth_key_challenges_tests::stores_have_distinct_instance_bindings`.
    let env = open_env();
    let alice_id = env.user_dir.user_id("alice").expect("alice resolves");
    let session = fresh_session(&env, alice_id, "alice", false);
    let keypair = Ed25519Keypair::from_seed(&[0x77; 32]);
    let (challenge_id, nonce) = begin_for(&env, &session, &keypair);
    let signature = keypair.sign(&nonce).to_vec();
    let other_store = AuthKeyEnrollmentChallenges::new();
    let foreign = KeyAdminContext {
        admin: Some(&env.admin),
        session: &session,
        challenges: &other_store,
        family_store: None,
        session_store: None,
    };
    let response = add_auth_key(
        foreign,
        None,
        challenge_id,
        keypair.public_bytes().to_vec(),
        signature,
    );
    assert_eq!(fault_code_of(response), WireFaultCode::Validation);
}

#[test]
fn credential_epoch_change_between_begin_and_add_conflicts() {
    let env = open_env();
    let alice_id = env.user_dir.user_id("alice").expect("alice resolves");
    let session = fresh_session(&env, alice_id, "alice", false);
    let keypair = Ed25519Keypair::from_seed(&[0x77; 32]);
    let (challenge_id, nonce) = begin_for(&env, &session, &keypair);
    env.user_dir
        .set_superuser("alice", true, env.now)
        .expect("bump epoch");
    let signature = keypair.sign(&nonce).to_vec();
    let response = add_auth_key(
        ctx(&env, &session),
        None,
        challenge_id,
        keypair.public_bytes().to_vec(),
        signature,
    );
    assert_eq!(fault_code_of(response), WireFaultCode::ConflictingBinding);
    let keys = env
        .user_dir
        .list_auth_keys_by_user_id(&alice_id)
        .expect("list keys");
    assert!(keys.iter().filter(|k| k.is_active()).count() == 0);
}

#[test]
fn revoke_roundtrip_and_unknown_kid() {
    let env = open_env();
    let alice_id = env.user_dir.user_id("alice").expect("alice resolves");
    let session = fresh_session(&env, alice_id, "alice", false);
    let keypair = Ed25519Keypair::from_seed(&[0x77; 32]);
    let public_key = keypair.public_bytes().to_vec();
    let (challenge_id, nonce) = begin_for(&env, &session, &keypair);
    let signature = keypair.sign(&nonce).to_vec();
    let DbResponse::AuthKeyAdded { key } = add_auth_key(
        ctx(&env, &session),
        None,
        challenge_id,
        public_key,
        signature,
    ) else {
        panic!("expected AuthKeyAdded");
    };
    let response = revoke_auth_key(ctx(&env, &session), None, key.kid.clone());
    let DbResponse::AuthKeyRevoked { kid } = response else {
        panic!("expected AuthKeyRevoked");
    };
    assert_eq!(kid, key.kid);
    let keys = env
        .user_dir
        .list_auth_keys_by_user_id(&alice_id)
        .expect("list keys");
    assert!(keys.iter().any(|k| k.kid == kid && !k.is_active()));
    assert_eq!(
        fault_code_of(revoke_auth_key(
            ctx(&env, &session),
            None,
            "k-missing".to_string()
        )),
        WireFaultCode::NotFound
    );
}

#[test]
fn last_recovery_credential_revocation_is_refused() {
    let env = open_env();
    let alice_id = env.user_dir.user_id("alice").expect("alice resolves");
    let session = fresh_session(&env, alice_id, "alice", false);
    let keypair = Ed25519Keypair::from_seed(&[0x77; 32]);
    let public_key = keypair.public_bytes().to_vec();
    let (challenge_id, nonce) = begin_for(&env, &session, &keypair);
    let signature = keypair.sign(&nonce).to_vec();
    let DbResponse::AuthKeyAdded { key } = add_auth_key(
        ctx(&env, &session),
        None,
        challenge_id,
        public_key,
        signature,
    ) else {
        panic!("expected AuthKeyAdded");
    };
    env.user_dir
        .set_password_login_disabled("alice", true, "test", env.now)
        .expect("disable password login");
    let response = revoke_auth_key(ctx(&env, &session), None, key.kid.clone());
    assert_eq!(fault_code_of(response), WireFaultCode::Validation);
    let keys = env
        .user_dir
        .list_auth_keys_by_user_id(&alice_id)
        .expect("list keys");
    assert!(keys.iter().any(|k| k.kid == key.kid && k.is_active()));
}

#[test]
fn revoke_ends_live_sessions_and_families() {
    let env = open_env();
    let alice_id = env.user_dir.user_id("alice").expect("alice resolves");
    let session = fresh_session(&env, alice_id, "alice", false);
    let keypair = Ed25519Keypair::from_seed(&[0x77; 32]);
    let public_key = keypair.public_bytes().to_vec();
    let (challenge_id, nonce) = begin_for(&env, &session, &keypair);
    let signature = keypair.sign(&nonce).to_vec();
    let DbResponse::AuthKeyAdded { key } = add_auth_key(
        ctx(&env, &session),
        None,
        challenge_id,
        public_key,
        signature,
    ) else {
        panic!("expected AuthKeyAdded");
    };

    let session_store = Arc::new(SessionStore::new());
    let sid = [0x5A; 32];
    session_store.insert(sid, fresh_session(&env, alice_id, "alice", false));
    assert!(session_store.lookup(&sid).is_some());

    let family_store = Arc::new(SessionFamilyStore::new());
    let epoch = env
        .user_dir
        .state_by_user_id(&alice_id)
        .expect("alice state")
        .credential_epoch;
    let opened = family_store
        .open_family(
            NewFamily {
                user_id: alice_id,
                credential_id: String::new(),
                credential_epoch: epoch,
                audience: "shamir-db".to_string(),
                origin: None,
                binding: SessionBindingProfile::new(
                    "tcp".to_string(),
                    TransportKind::Tcp,
                    BindingMode::TlsExporter,
                    [0; 32],
                ),
                holder: HolderSigner::Mac(Zeroizing::new([0x5c; 32])).verifying(),
            },
            env.now,
        )
        .expect("open family");
    assert!(family_store.snapshot_for_handle(&opened.handle).is_some());

    let kill_ctx = KeyAdminContext {
        admin: Some(&env.admin),
        session: &session,
        challenges: &env.challenges,
        family_store: Some(&family_store),
        session_store: Some(&session_store),
    };
    let DbResponse::AuthKeyRevoked { .. } = revoke_auth_key(kill_ctx, None, key.kid) else {
        panic!("expected AuthKeyRevoked");
    };
    assert!(session_store.lookup(&sid).is_none());
    assert!(family_store.snapshot_for_handle(&opened.handle).is_none());
}
