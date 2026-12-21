//! Credential metadata: legacy (pre-field) record reads as old behavior,
//! password-login gating, quarantine lifecycle, and credential-epoch
//! advancement across every account-wide change.

use serde::Serialize;
use shamir_connect::common::crypto::StoredKey;
use shamir_connect::common::error::Error;
use shamir_connect::common::kdf_params::KdfParams;
use shamir_connect::server::admin::UserDirectory;
use shamir_query_types::auth::auth_key::AuthKeyAlgorithm;

use crate::auth_keys::AuthCredentialMetadata;
use crate::auth_keys::AuthKeyAuditAction;
use crate::user_directory::record::{PersistedKdfParams, PersistedUser, USERS_KEYSPACE};
use crate::user_directory::FjallUserDirectory;

use super::support::{audit_len, enroll, keypair, new_directory, seed_user, user_record};

/// Old-shape persisted user lacking `credential_epoch`,
/// `password_login_disabled`, and `credentials_quarantined`.
#[derive(Serialize)]
struct LegacyUser {
    #[serde(with = "serde_bytes")]
    user_id: Vec<u8>,
    #[serde(with = "serde_bytes")]
    salt: Vec<u8>,
    #[serde(with = "serde_bytes")]
    stored_key: Vec<u8>,
    #[serde(with = "serde_bytes")]
    server_key: Vec<u8>,
    kdf_params: PersistedKdfParams,
    roles: Vec<String>,
    tickets_invalid_before_ns: u64,
}

fn legacy_metadata() -> AuthCredentialMetadata {
    AuthCredentialMetadata {
        credential_epoch: 0,
        password_login_disabled: false,
        credentials_quarantined: false,
        imported_disabled: false,
    }
}

#[test]
fn old_record_without_metadata_fields_reads_old_behavior() {
    let (tmp, directory) = new_directory();
    let user_id = seed_user(&directory, "legacy");
    drop(directory);

    // Overwrite the blob with an OLD-SHAPED record (no new fields).
    let reference = PersistedUser::from_record(user_id, &user_record(), Vec::new(), false, None);
    let legacy = LegacyUser {
        user_id: reference.user_id.clone(),
        salt: reference.salt.clone(),
        stored_key: reference.stored_key.clone(),
        server_key: reference.server_key.clone(),
        kdf_params: PersistedKdfParams::from(&user_record().kdf_params),
        roles: reference.roles.clone(),
        tickets_invalid_before_ns: reference.tickets_invalid_before_ns,
    };
    let db = fjall::Database::builder(tmp.path())
        .open()
        .expect("raw open");
    let users = db
        .keyspace(USERS_KEYSPACE, fjall::KeyspaceCreateOptions::default)
        .expect("users keyspace");
    let bytes = rmp_serde::to_vec_named(&legacy).expect("encode legacy record");
    users
        .insert("legacy".as_bytes(), bytes.as_slice())
        .expect("insert legacy blob");
    db.persist(fjall::PersistMode::SyncAll)
        .expect("persist legacy blob");
    drop(db);

    let directory = FjallUserDirectory::open(tmp.path()).expect("reopen");
    assert_eq!(
        directory
            .auth_credential_metadata("legacy")
            .expect("metadata"),
        Some(legacy_metadata())
    );
    assert!(
        directory
            .password_login_enabled("legacy")
            .expect("password_login_enabled"),
        "legacy record must read as password-enabled"
    );
    assert!(directory.lookup_by_name("legacy").is_some());
    let state = directory.state_by_user_id(&user_id).expect("state");
    assert_eq!(state.credential_epoch, 0);
    assert!(!state.password_login_disabled);
    assert!(!state.credentials_quarantined);
    assert!(!state.disabled);
    let listed = directory.list_all().expect("list_all");
    assert!(listed.iter().any(|(_, s)| s.username == "legacy"));
}

#[test]
fn disable_password_login_blocks_password_auth_and_advances_epoch() {
    let (_tmp, directory) = new_directory();
    let user_id = seed_user(&directory, "u");
    enroll(&directory, "u", 1, "key", 100);

    let metadata = directory
        .auth_credential_metadata("u")
        .expect("metadata")
        .expect("present");
    assert_eq!(metadata.credential_epoch, 0);
    assert!(!metadata.password_login_disabled);
    assert!(directory.lookup_by_name("u").is_some());

    assert!(
        directory
            .set_password_login_disabled("u", true, "u", 50)
            .expect("disable"),
        "first disable must change"
    );
    let metadata = directory
        .auth_credential_metadata("u")
        .expect("metadata")
        .expect("present");
    assert_eq!(metadata.credential_epoch, 1);
    assert!(metadata.password_login_disabled);
    assert!(
        !directory
            .password_login_enabled("u")
            .expect("password_login_enabled"),
        "password login must read disabled"
    );
    assert!(directory.lookup_by_name("u").is_none());
    assert_eq!(directory.floor_if_present(&user_id), Some(50));
    let audit = directory.list_auth_key_audit_records().expect("audit");
    assert_eq!(audit.len(), 2);
    assert_eq!(audit[1].action, AuthKeyAuditAction::DisablePasswordLogin);

    assert!(
        !directory
            .set_password_login_disabled("u", true, "u", 55)
            .expect("idempotent disable"),
        "retry must be a no-op"
    );
    let metadata = directory
        .auth_credential_metadata("u")
        .expect("metadata")
        .expect("present");
    assert_eq!(metadata.credential_epoch, 1);
    assert_eq!(audit_len(&directory), 2);

    assert!(
        directory
            .set_password_login_disabled("u", false, "u", 60)
            .expect("enable"),
        "re-enable must change"
    );
    let metadata = directory
        .auth_credential_metadata("u")
        .expect("metadata")
        .expect("present");
    assert_eq!(metadata.credential_epoch, 2);
    assert!(directory.lookup_by_name("u").is_some());
    assert_eq!(directory.floor_if_present(&user_id), Some(60));
    let audit = directory.list_auth_key_audit_records().expect("audit");
    assert_eq!(audit.len(), 3);
    assert_eq!(audit[2].action, AuthKeyAuditAction::EnablePasswordLogin);
}

#[test]
fn disable_password_login_requires_active_key() {
    let (_tmp, directory) = new_directory();
    seed_user(&directory, "u");
    assert!(matches!(
        directory.set_password_login_disabled("u", true, "u", 50),
        Err(Error::InvalidInput(_))
    ));
    let metadata = directory
        .auth_credential_metadata("u")
        .expect("metadata")
        .expect("present");
    assert_eq!(metadata.credential_epoch, 0);
    assert!(!metadata.password_login_disabled);
    assert!(
        directory
            .password_login_enabled("u")
            .expect("password_login_enabled"),
        "refused disable must leave password login usable"
    );
    assert_eq!(audit_len(&directory), 0);
}

#[test]
fn restore_quarantine_blocks_until_audited_release() {
    let (_tmp, directory) = new_directory();
    let alice_id = seed_user(&directory, "alice");
    let bob_id = seed_user(&directory, "bob");
    enroll(&directory, "alice", 1, "key", 100);
    enroll(&directory, "bob", 2, "key", 100);

    assert_eq!(
        directory
            .quarantine_all_credentials("restore", 300)
            .expect("quarantine all"),
        2
    );
    for name in ["alice", "bob"] {
        let metadata = directory
            .auth_credential_metadata(name)
            .expect("metadata")
            .expect("present");
        assert!(
            metadata.credentials_quarantined,
            "{name} must be quarantined"
        );
        assert_eq!(metadata.credential_epoch, 1);
        assert!(
            !directory
                .password_login_enabled(name)
                .expect("password_login_enabled"),
            "{name} password login must read disabled"
        );
    }
    assert_eq!(directory.floor_if_present(&alice_id), Some(300));
    assert_eq!(directory.floor_if_present(&bob_id), Some(300));
    assert!(directory.lookup_by_name("alice").is_none());
    assert!(directory.lookup_by_name("bob").is_none());
    assert_eq!(audit_len(&directory), 4);

    assert_eq!(
        directory
            .quarantine_all_credentials("restore", 400)
            .expect("idempotent quarantine"),
        0,
        "already-quarantined directory must write nothing"
    );
    for name in ["alice", "bob"] {
        let metadata = directory
            .auth_credential_metadata(name)
            .expect("metadata")
            .expect("present");
        assert_eq!(metadata.credential_epoch, 1);
    }
    assert_eq!(audit_len(&directory), 4);

    // Quarantined accounts refuse key enrollment AND revocation.
    assert!(matches!(
        directory.enroll_auth_key(
            "alice",
            AuthKeyAlgorithm::Ed25519,
            &keypair(3).public_bytes(),
            "key",
            "alice",
            450,
        ),
        Err(Error::InvalidInput(_))
    ));
    let alice_kid = directory.list_auth_keys("alice").expect("list")[0]
        .kid
        .clone();
    assert!(matches!(
        directory.revoke_auth_key("alice", &alice_kid, "alice", 450),
        Err(Error::InvalidInput(_))
    ));
    assert_eq!(audit_len(&directory), 4);

    assert!(
        directory
            .release_credential_quarantine("alice", "operator", 500)
            .expect("release alice"),
        "release must change"
    );
    let metadata = directory
        .auth_credential_metadata("alice")
        .expect("metadata")
        .expect("present");
    assert!(!metadata.credentials_quarantined);
    assert_eq!(metadata.credential_epoch, 2);
    assert_eq!(directory.floor_if_present(&alice_id), Some(500));
    let bob_metadata = directory
        .auth_credential_metadata("bob")
        .expect("metadata")
        .expect("present");
    assert!(bob_metadata.credentials_quarantined);
    let audit = directory.list_auth_key_audit_records().expect("audit");
    assert_eq!(audit.len(), 5);
    assert_eq!(audit[4].action, AuthKeyAuditAction::ReleaseQuarantine);

    assert!(
        !directory
            .release_credential_quarantine("alice", "operator", 550)
            .expect("idempotent release"),
        "retry release must be a no-op"
    );
    assert_eq!(audit_len(&directory), 5);

    // Released alice is usable again; quarantined bob is not.
    assert!(directory.lookup_by_name("alice").is_some());
    let outcome = directory
        .enroll_auth_key(
            "alice",
            AuthKeyAlgorithm::Ed25519,
            &keypair(4).public_bytes(),
            "key",
            "alice",
            600,
        )
        .expect("enroll after release");
    assert!(outcome.created);
    assert!(directory.lookup_by_name("bob").is_none());
    assert!(matches!(
        directory.enroll_auth_key(
            "bob",
            AuthKeyAlgorithm::Ed25519,
            &keypair(5).public_bytes(),
            "key",
            "bob",
            600,
        ),
        Err(Error::InvalidInput(_))
    ));
}

#[test]
fn account_wide_changes_advance_credential_epoch() {
    let (_tmp, directory) = new_directory();
    seed_user(&directory, "u");
    let epoch = |d: &FjallUserDirectory| -> u64 {
        d.auth_credential_metadata("u")
            .expect("metadata")
            .expect("present")
            .credential_epoch
    };
    assert_eq!(epoch(&directory), 0);

    assert!(
        directory
            .update_roles("u", vec!["reader".to_string()], 10)
            .expect("update_roles"),
        "role change must be a real change"
    );
    assert_eq!(epoch(&directory), 1);
    assert_eq!(
        directory.floor_if_present(&epoch_user_id(&directory, "u")),
        Some(10)
    );
    assert!(
        !directory
            .update_roles("u", vec!["reader".to_string()], 5)
            .expect("idempotent update_roles"),
        "same roles at an older timestamp must be a no-op"
    );
    assert_eq!(epoch(&directory), 1);

    assert!(
        directory
            .update_credentials(
                "u",
                [7; 16],
                StoredKey([8; 32]),
                [9; 32],
                KdfParams::DEFAULT,
                20
            )
            .expect("update_credentials"),
        "credential change must be a real change"
    );
    assert_eq!(epoch(&directory), 2);
    assert!(
        directory
            .set_superuser("u", true, 30)
            .expect("set_superuser"),
        "superuser grant must be a real change"
    );
    assert_eq!(epoch(&directory), 3);
    assert!(
        directory
            .set_replicator("u", true, 40)
            .expect("set_replicator"),
        "replicator grant must be a real change"
    );
    assert_eq!(epoch(&directory), 4);
    assert!(
        directory.grant_role("u", "writer", 50).expect("grant_role"),
        "grant must be a real change"
    );
    assert_eq!(epoch(&directory), 5);
    assert!(
        !directory
            .grant_role("u", "writer", 55)
            .expect("idempotent grant"),
        "duplicate grant must be a no-op"
    );
    assert_eq!(epoch(&directory), 5);
    assert!(
        directory
            .revoke_role("u", "writer", 60)
            .expect("revoke_role"),
        "revoke must be a real change"
    );
    assert_eq!(epoch(&directory), 6);
    assert!(
        !directory
            .revoke_role("u", "writer", 65)
            .expect("idempotent revoke"),
        "duplicate revoke must be a no-op"
    );
    assert_eq!(epoch(&directory), 6);
}

fn epoch_user_id(directory: &FjallUserDirectory, username: &str) -> [u8; 16] {
    directory
        .user_id(username)
        .expect("user_id for seeded user")
}
