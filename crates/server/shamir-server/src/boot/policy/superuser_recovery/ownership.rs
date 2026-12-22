//! The command runs as root, the server usually does not: files the stores
//! create meanwhile go back to the owner of their tree.

#[cfg(unix)]
use std::fs;
#[cfg(unix)]
use std::os::unix::fs::{lchown, MetadataExt};
use std::path::Path;
#[cfg(unix)]
use std::path::PathBuf;

/// Runs `work`, then gives what it left owned by root to the previous owner of
/// each store. Symlinks inside a store are never followed.
#[cfg(unix)]
pub(super) fn keeping_owners<T>(data_dir: &Path, work: impl FnOnce() -> T) -> T {
    let users = owner_of(&data_dir.join("users"));
    let server_meta = owner_of(&data_dir.join("server_meta"));
    let out = work();
    if let Some((_, owner)) = &users {
        give_back(&data_dir.join(".shamir.lock"), *owner);
    }
    for (root, owner) in users.iter().chain(&server_meta) {
        give_back(root, *owner);
    }
    out
}

/// The store's real directory and its `(uid, gid)`.
#[cfg(unix)]
fn owner_of(store: &Path) -> Option<(PathBuf, (u32, u32))> {
    let root = fs::canonicalize(store).ok()?;
    let meta = fs::metadata(&root).ok()?;
    Some((root, (meta.uid(), meta.gid())))
}

#[cfg(unix)]
fn give_back(path: &Path, (uid, gid): (u32, u32)) {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return;
    };
    if meta.uid() == 0 && uid != 0 {
        if let Err(e) = lchown(path, Some(uid), Some(gid)) {
            tracing::warn!(
                ?path,
                ?e,
                "recovery: could not give the file back to its owner"
            );
        }
    }
    if !meta.is_dir() {
        return;
    }
    match fs::read_dir(path) {
        Ok(entries) => {
            for entry in entries.flatten() {
                give_back(&entry.path(), (uid, gid));
            }
        }
        Err(e) => tracing::warn!(?path, ?e, "recovery: could not list the directory"),
    }
}

/// Windows files inherit their access from the directory.
#[cfg(not(unix))]
pub(super) fn keeping_owners<T>(_data_dir: &Path, work: impl FnOnce() -> T) -> T {
    work()
}
