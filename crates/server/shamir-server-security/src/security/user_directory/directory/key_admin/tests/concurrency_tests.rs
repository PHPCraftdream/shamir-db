//! Concurrency: the `write_lock` critical section must make enrollment-cap,
//! duplicate-enrollment, and last-credential races deterministic — no lost
//! updates, no duplicate keys, no failed-operation audit noise.

use std::sync::{Arc, Barrier};
use std::thread;

use shamir_connect::common::error::Error;
use shamir_query_types::auth::auth_key::AuthKeyAlgorithm;

use crate::auth_keys::{AuthKeyEnrollmentOutcome, AuthKeyRevokeError};
use crate::user_directory::FjallUserDirectory;

use super::support::{audit_len, enroll, keypair, new_directory, seed_user};

fn enroll_outcome(
    dir: &FjallUserDirectory,
    seed: u8,
    label: &str,
) -> shamir_connect::common::error::Result<AuthKeyEnrollmentOutcome> {
    dir.enroll_auth_key(
        "u",
        AuthKeyAlgorithm::Ed25519,
        &keypair(seed).public_bytes(),
        label,
        "actor",
        100,
    )
}

#[test]
fn concurrent_enrollment_enforces_cap() {
    let (_tmp, directory) = new_directory();
    seed_user(&directory, "u");
    let dir = Arc::new(directory);
    let barrier = Arc::new(Barrier::new(12));

    let handles: Vec<_> = (0..12)
        .map(|i| {
            let dir = Arc::clone(&dir);
            let barrier = Arc::clone(&barrier);
            thread::spawn(move || {
                barrier.wait();
                enroll_outcome(&dir, i as u8, "key")
            })
        })
        .collect();
    let results: Vec<_> = handles
        .into_iter()
        .map(|h| h.join().expect("join"))
        .collect();

    let created = results
        .iter()
        .filter(|r| r.as_ref().is_ok_and(|o| o.created))
        .count();
    let rejected = results
        .iter()
        .filter(|r| matches!(r, Err(Error::InvalidInput(_))))
        .count();
    assert_eq!(created, 8, "exactly the cap must be created");
    assert_eq!(rejected, 4, "over-cap enrollments must be refused");
    let listed = dir.list_auth_keys("u").expect("list");
    assert_eq!(listed.iter().filter(|k| k.is_active()).count(), 8);
    assert_eq!(listed.len(), 8);
    assert_eq!(audit_len(&dir), 8, "failed operations must not be audited");
}

#[test]
fn concurrent_same_key_enrollment_creates_one_key() {
    let (_tmp, directory) = new_directory();
    seed_user(&directory, "u");
    let dir = Arc::new(directory);
    let barrier = Arc::new(Barrier::new(8));

    let handles: Vec<_> = (0..8)
        .map(|_| {
            let dir = Arc::clone(&dir);
            let barrier = Arc::clone(&barrier);
            thread::spawn(move || {
                barrier.wait();
                dir.enroll_auth_key(
                    "u",
                    AuthKeyAlgorithm::Ed25519,
                    &keypair(0xAB).public_bytes(),
                    "laptop",
                    "actor",
                    100,
                )
            })
        })
        .collect();
    let results: Vec<_> = handles
        .into_iter()
        .map(|h| h.join().expect("join"))
        .collect();

    assert!(
        results.iter().all(|r| r.is_ok()),
        "all retries must succeed"
    );
    let created: Vec<_> = results
        .iter()
        .filter_map(|r| r.as_ref().ok())
        .filter(|o| o.created)
        .collect();
    assert_eq!(created.len(), 1, "exactly one thread creates the key");
    let kid = &created[0].key.kid;
    assert!(
        results
            .iter()
            .filter_map(|r| r.as_ref().ok())
            .all(|o| o.key.kid == *kid),
        "every retry must observe the same kid"
    );
    assert_eq!(dir.list_auth_keys("u").expect("list").len(), 1);
    assert_eq!(audit_len(&dir), 1);
}

#[test]
fn concurrent_last_credential_revocation_race() {
    let (_tmp, directory) = new_directory();
    seed_user(&directory, "u");
    let a = enroll(&directory, "u", 1, "a", 100);
    let b = enroll(&directory, "u", 2, "b", 100);
    assert!(
        directory
            .set_password_login_disabled("u", true, "u", 10)
            .expect("disable password login"),
        "disable must be a real change"
    );

    let dir = Arc::new(directory);
    let barrier = Arc::new(Barrier::new(2));
    let kids = [a.kid.clone(), b.kid.clone()];
    let handles: Vec<_> = kids
        .into_iter()
        .map(|kid| {
            let dir = Arc::clone(&dir);
            let barrier = Arc::clone(&barrier);
            thread::spawn(move || {
                barrier.wait();
                dir.revoke_auth_key("u", &kid, "u", 200)
            })
        })
        .collect();
    let results: Vec<_> = handles
        .into_iter()
        .map(|h| h.join().expect("join"))
        .collect();

    let revoked = results
        .iter()
        .filter(|r| r.as_ref().is_ok_and(|o| o.revoked))
        .count();
    let refused = results
        .iter()
        .filter(|r| matches!(r, Err(AuthKeyRevokeError::LastRecoveryCredential)))
        .count();
    assert_eq!(revoked, 1, "exactly one revoke must win");
    assert_eq!(refused, 1, "the last-credential guard must fire once");
    let listed = dir.list_auth_keys("u").expect("list");
    assert_eq!(listed.iter().filter(|k| k.is_active()).count(), 1);
    assert_eq!(audit_len(&dir), 4, "2 enroll + 1 disable + 1 revoke");
}

#[test]
fn concurrent_same_key_revoke_is_idempotent() {
    let (_tmp, directory) = new_directory();
    seed_user(&directory, "u");
    let record = enroll(&directory, "u", 3, "key", 100);

    let dir = Arc::new(directory);
    let barrier = Arc::new(Barrier::new(4));
    let handles: Vec<_> = (0..4)
        .map(|_| {
            let dir = Arc::clone(&dir);
            let barrier = Arc::clone(&barrier);
            let kid = record.kid.clone();
            thread::spawn(move || {
                barrier.wait();
                dir.revoke_auth_key("u", &kid, "actor", 200)
            })
        })
        .collect();
    let results: Vec<_> = handles
        .into_iter()
        .map(|h| h.join().expect("join"))
        .collect();

    assert!(
        results.iter().all(|r| r.is_ok()),
        "all retries must succeed"
    );
    let revoked = results
        .iter()
        .filter_map(|r| r.as_ref().ok())
        .filter(|o| o.revoked)
        .count();
    assert_eq!(revoked, 1, "exactly one thread performs the revoke");
    assert_eq!(audit_len(&dir), 2);
}
