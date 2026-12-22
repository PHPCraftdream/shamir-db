//! Windows: an elevated command refuses a reparse point at any depth.

use std::path::Path;
use std::process::Command;

use tempfile::TempDir;

use super::super::access::{AccessError, DataUse};
use super::super::reparse::enter_as;

fn junction(target: &Path, link: &Path) {
    let status = Command::new("cmd")
        .args(["/c", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .status()
        .expect("mklink");
    assert!(status.success());
}

fn data_dir() -> TempDir {
    let temp = TempDir::new().expect("tempdir");
    for name in ["users/a", "server_meta", "shamir_db_meta.redb/a"] {
        std::fs::create_dir_all(temp.path().join(name)).expect("dir");
    }
    temp
}

#[test]
fn a_nested_reparse_point_is_refused_for_an_elevated_caller_only() {
    for store in ["users", "shamir_db_meta.redb"] {
        let temp = data_dir();
        let elsewhere = TempDir::new().expect("tempdir");
        // Component by component: `cmd` reads a `/` in a path as a switch.
        let nested = temp.path().join(store).join("a").join("link");
        junction(elsewhere.path(), &nested);

        let refused = enter_as(DataUse::Inside(temp.path()), true);
        assert!(
            matches!(refused, Err(AccessError::Link(_))),
            "{store}: {refused:?}"
        );
        enter_as(DataUse::Inside(temp.path()), false).expect("its own rights");
    }
}

#[test]
fn a_linked_target_of_a_new_data_directory_is_refused() {
    let temp = TempDir::new().expect("tempdir");
    let elsewhere = TempDir::new().expect("tempdir");
    let target = temp.path().join("data");
    junction(elsewhere.path(), &target);

    for data_use in [DataUse::Replace(&target), DataUse::Create(&target)] {
        let refused = enter_as(data_use, true);
        assert!(
            matches!(refused, Err(AccessError::Link(_))),
            "{data_use:?}: {refused:?}"
        );
    }
}

#[test]
fn a_clean_directory_is_let_in() {
    let temp = data_dir();
    enter_as(DataUse::Inside(temp.path()), true).expect("no reparse point");
    enter_as(DataUse::Inside(&temp.path().join("absent")), true).expect("not created yet");
}
