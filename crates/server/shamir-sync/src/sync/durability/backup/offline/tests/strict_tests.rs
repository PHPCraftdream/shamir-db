//! A source is opened through directory handles, following no link another
//! account could have placed, and a refusal names nothing.

use std::fs;
use std::io::ErrorKind;
#[cfg(unix)]
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};
use tempfile::TempDir;

use super::super::strict::{list_strict, open_strict, EntryKind};
use crate::sync::durability::backup::{backup, restore_with_probe};
#[cfg(unix)]
use crate::sync::durability::backup::{open_source_file, resolve_source};

/// A temporary directory under its link-free name.
fn scratch() -> (TempDir, PathBuf) {
    let temp = TempDir::new().expect("tempdir");
    let root = fs::canonicalize(temp.path()).expect("canonical");
    (temp, root)
}

/// A directory link that needs no privilege: a symlink, or a junction.
#[cfg(unix)]
fn link_dir(target: &Path, link: &Path) {
    symlink(target, link).expect("symlink");
}

#[cfg(windows)]
fn link_dir(target: &Path, link: &Path) {
    let status = std::process::Command::new("cmd")
        .args(["/c", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .status()
        .expect("mklink");
    assert!(status.success());
}

/// As after a directory is swapped for a link between the listing and the
/// open.
#[test]
fn no_link_is_followed_at_any_depth() {
    let (_temp, root) = scratch();
    let inner = root.join("real").join("inner");
    fs::create_dir_all(&inner).expect("dirs");
    fs::write(inner.join("file"), b"x").expect("file");
    let swapped = root.join("swapped");
    link_dir(&root.join("real"), &swapped);

    open_strict(&inner.join("file")).expect("no link on the way");
    let refused = open_strict(&swapped.join("inner").join("file")).expect_err("a link above");
    assert_eq!(refused.kind(), ErrorKind::InvalidData, "{refused}");
    assert!(list_strict(&swapped).is_err());
    assert!(list_strict(&swapped.join("inner")).is_err());

    let mut listed = list_strict(&root).expect("list");
    listed.sort_by(|left, right| left.0.cmp(&right.0));
    let kinds: Vec<EntryKind> = listed.iter().map(|(_, kind)| *kind).collect();
    assert_eq!(kinds, [EntryKind::Dir, EntryKind::Other]);
}

/// A link in a directory anyone can write into could be anyone's.
#[cfg(unix)]
#[test]
fn a_source_behind_a_link_others_could_place_is_refused() {
    let (_temp, root) = scratch();
    let data = root.join("data");
    fs::create_dir(&data).expect("data");
    fs::write(data.join("file"), b"x").expect("file");
    let own = root.join("own");
    link_dir(&data, &own);
    assert_eq!(resolve_source(&own).expect("the caller's own link"), data);

    let shared = root.join("shared");
    fs::create_dir(&shared).expect("shared");
    fs::set_permissions(&shared, fs::Permissions::from_mode(0o777)).expect("chmod");
    let planted = shared.join("data");
    link_dir(&data, &planted);

    assert!(resolve_source(&planted).is_err());
    assert!(open_source_file(&planted.join("file")).is_err());
    let out = root.join("out");
    assert!(backup(&planted, &out).is_err());
    assert!(!out.exists(), "nothing was copied");
}

/// The error of a refused restore shows neither the file nor what is in it.
#[test]
fn a_refused_restore_names_no_file_size_or_hash() {
    let (_temp, root) = scratch();
    let data = root.join("data");
    fs::create_dir(&data).expect("data");
    fs::write(data.join("account-list.bin"), b"as backed up").expect("file");
    let snapshot = backup(&data, &root.join("snapshots"))
        .expect("backup")
        .dest_dir;
    let other = b"what was put there instead, longer";
    fs::write(snapshot.join("account-list.bin"), other).expect("swap");

    let error = restore_with_probe(&snapshot, &root.join("target"), true, |_| Ok(()))
        .expect_err("a changed file refuses");

    let hash = hex::encode(Sha256::digest(other));
    let text = error.to_string();
    assert!(!text.contains("account-list"), "{text}");
    assert!(!text.contains(&hash), "{text}");
    assert!(!text.contains(&other.len().to_string()), "{text}");
    assert!(!format!("{error:?}").contains(&hash));
}
