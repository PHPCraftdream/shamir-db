//! The maintenance lock is not opened through a link and does not overwrite a
//! file that has another name.

use std::fs;
#[cfg(windows)]
use std::process::Command;

use tempfile::TempDir;

use crate::maintenance_lock;

#[test]
fn a_hard_linked_file_is_not_rewritten() {
    let dir = TempDir::new().unwrap();
    let victim = dir.path().join("victim");
    fs::write(&victim, b"not a lock file").unwrap();
    fs::hard_link(&victim, dir.path().join(".shamir.lock")).unwrap();

    drop(maintenance_lock::acquire(dir.path()).unwrap());

    assert_eq!(fs::read(&victim).unwrap(), b"not a lock file");
}

#[cfg(unix)]
#[test]
fn a_symlink_is_not_followed() {
    let dir = TempDir::new().unwrap();
    let victim = dir.path().join("victim");
    let lock = dir.path().join(".shamir.lock");
    std::os::unix::fs::symlink(&victim, &lock).unwrap();

    assert!(maintenance_lock::acquire(dir.path()).is_err());
    assert!(!victim.exists(), "a dangling link must create nothing");

    fs::write(&victim, b"keep me").unwrap();
    assert!(maintenance_lock::acquire(dir.path()).is_err());
    assert_eq!(fs::read(&victim).unwrap(), b"keep me");
}

/// A junction needs no privilege, unlike a file symlink.
#[cfg(windows)]
#[test]
fn a_junction_is_not_followed() {
    let dir = TempDir::new().unwrap();
    let target = dir.path().join("target");
    fs::create_dir(&target).unwrap();
    let status = Command::new("cmd")
        .args(["/c", "mklink", "/J"])
        .arg(dir.path().join(".shamir.lock"))
        .arg(&target)
        .status()
        .unwrap();
    assert!(status.success());
    fs::remove_dir(&target).unwrap();

    assert!(maintenance_lock::acquire(dir.path()).is_err());
    assert!(!target.exists(), "nothing is created through the junction");
}
