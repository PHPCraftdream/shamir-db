//! Revocation behavior: durable revoke + audit, idempotent retry, unknown
//! key refusal, and the last-usable-recovery-credential guard.

use shamir_connect::common::error::Error;
use shamir_connect::server::admin::UserDirectory;

use crate::auth_keys::AuthKeyAuditAction;

use super::support::{audit_len, enroll, new_directory, seed_user};

#[test]
fn revoke_marks_key_revoked_and_audits_once() {
    let (_tmp, directory) = new_directory();
    let user_id = seed_user(&directory, "u");
    let record = enroll(&directory, "u", 4, "key", 100);

    let outcome = directory
        .revoke_auth_key("u", &record.kid, "alice", 200)
        .expect("revoke");
    assert!(outcome.revoked);
    assert_eq!(outcome.key.revoked_at_ns, Some(200));

    let listed = directory.list_auth_keys("u").expect("list");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].revoked_at_ns, Some(200));
    let lookup = directory
        .lookup_auth_key(&user_id, &record.kid)
        .expect("lookup")
        .expect("still stored");
    assert_eq!(lookup.revoked_at_ns, Some(200));

    let audit = directory.list_auth_key_audit_records().expect("audit");
    assert_eq!(audit.len(), 2);
    assert_eq!(audit[1].action, AuthKeyAuditAction::RevokeAuthKey);
    assert_eq!(audit[1].kid, Some(record.kid.clone()));
    assert_eq!(audit[1].fingerprint, Some(record.fingerprint.clone()));

    let retry = directory
        .revoke_auth_key("u", &record.kid, "alice", 300)
        .expect("retry revoke");
    assert!(!retry.revoked);
    assert_eq!(retry.key.revoked_at_ns, Some(200));
    assert_eq!(audit_len(&directory), 2);
}

#[test]
fn revoke_unknown_key_is_refused() {
    let (_tmp, directory) = new_directory();
    seed_user(&directory, "u");
    let record = enroll(&directory, "u", 5, "key", 100);

    assert!(matches!(
        directory.revoke_auth_key("u", "k-deadbeefdeadbeefdeadbeefdeadbeef", "alice", 200),
        Err(Error::InvalidInput(_))
    ));
    let listed = directory.list_auth_keys("u").expect("list");
    assert_eq!(listed.len(), 1);
    assert!(listed[0].is_active());
    assert_eq!(audit_len(&directory), 1);

    assert!(matches!(
        directory.revoke_auth_key("ghost", &record.kid, "alice", 200),
        Err(Error::UserNotFound)
    ));
}

#[test]
fn revoke_refuses_last_usable_recovery_credential() {
    let (_tmp, directory) = new_directory();
    let _user_id = seed_user(&directory, "u");
    let a = enroll(&directory, "u", 6, "a", 100);
    assert!(
        directory
            .set_password_login_disabled("u", true, "u", 10)
            .expect("disable password login"),
        "first disable must change"
    );
    assert_eq!(audit_len(&directory), 2);

    assert!(matches!(
        directory.revoke_auth_key("u", &a.kid, "u", 300),
        Err(Error::InvalidInput(_))
    ));
    let listed = directory.list_auth_keys("u").expect("list");
    assert_eq!(listed.len(), 1);
    assert!(listed[0].is_active());

    let b = enroll(&directory, "u", 7, "b", 400);
    let revoked = directory
        .revoke_auth_key("u", &a.kid, "u", 500)
        .expect("revoke a");
    assert!(revoked.revoked);
    assert!(matches!(
        directory.revoke_auth_key("u", &b.kid, "u", 600),
        Err(Error::InvalidInput(_))
    ));
    let listed = directory.list_auth_keys("u").expect("list");
    assert_eq!(listed.iter().filter(|k| k.is_active()).count(), 1);

    assert!(
        directory
            .set_password_login_disabled("u", false, "u", 20)
            .expect("enable password login"),
        "re-enable must change"
    );
    let revoked = directory
        .revoke_auth_key("u", &b.kid, "u", 700)
        .expect("revoke b");
    assert!(revoked.revoked);
    let listed = directory.list_auth_keys("u").expect("list");
    assert_eq!(listed.iter().filter(|k| k.is_active()).count(), 0);
    assert!(directory.lookup_by_name("u").is_some());
}

#[test]
fn revoke_allows_last_key_when_password_login_usable() {
    let (_tmp, directory) = new_directory();
    seed_user(&directory, "u");
    let record = enroll(&directory, "u", 8, "key", 100);
    let revoked = directory
        .revoke_auth_key("u", &record.kid, "alice", 200)
        .expect("revoke last key with password usable");
    assert!(revoked.revoked);
    assert!(directory.lookup_by_name("u").is_some());
}
