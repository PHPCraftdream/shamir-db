//! Windows: the rights cannot be given up, so what a command works through
//! must hold no reparse point, and the checked stores must stay in place.

use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;

use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_SHARE_READ, FILE_SHARE_WRITE,
};

use super::access::{has_entries, AccessError, DataUse, OfflineAccess};
use crate::audit_appender::is_reserved_audit_name;
use crate::superuser_recovery::process_is_privileged;

/// The stores that are pinned at every depth.
const STORES: [&str; 2] = ["users", "server_meta"];

pub(super) fn enter(data_use: DataUse<'_>) -> Result<OfflineAccess, AccessError> {
    enter_as(data_use, process_is_privileged())
}

/// The recovery is checked whatever `privileged` says; other commands only
/// when they run with rights the data's owner does not have.
pub(super) fn enter_as(
    data_use: DataUse<'_>,
    privileged: bool,
) -> Result<OfflineAccess, AccessError> {
    let mut access = OfflineAccess::default();
    match data_use {
        DataUse::Existing(data_dir) => {
            server_data(data_dir, &mut access._held)?;
            access.dir = data_dir.to_path_buf();
        }
        _ if !privileged => {}
        DataUse::Inside(data_dir) => whole(data_dir, &mut access._held)?,
        DataUse::Create(target) if has_entries(target) => whole(target, &mut access._held)?,
        DataUse::Create(target) | DataUse::Replace(target) => refuse_if_reparse(target)?,
    }
    Ok(access)
}

/// What the recovery writes through.
fn server_data(data_dir: &Path, held: &mut Vec<File>) -> Result<(), AccessError> {
    for name in STORES {
        pin_tree(data_dir, &data_dir.join(name), held)?;
    }
    let checkpoint = data_dir.join("audit_checkpoint");
    if fs::symlink_metadata(&checkpoint).is_ok() {
        pin_tree(data_dir, &checkpoint, held)?;
    }
    for entry in fs::read_dir(data_dir).map_err(denied(data_dir))? {
        let entry = entry.map_err(denied(data_dir))?;
        let name = entry.file_name();
        if name == ".shamir.lock" || is_reserved_audit_name(&name) {
            refuse_if_reparse(&entry.path())?;
        }
    }
    Ok(())
}

/// Every entry below `data_dir`, which may not exist yet.
fn whole(data_dir: &Path, held: &mut Vec<File>) -> Result<(), AccessError> {
    let entries = match fs::read_dir(data_dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(AccessError::Access(data_dir.to_path_buf(), e)),
    };
    for entry in entries {
        let entry = entry.map_err(denied(data_dir))?;
        let path = entry.path();
        let meta = entry.metadata().map_err(denied(&path))?;
        if is_reparse(meta.file_attributes()) {
            return Err(AccessError::Link(path));
        }
        if !meta.is_dir() {
            continue;
        }
        if STORES.iter().any(|store| entry.file_name() == *store) {
            pin_tree(data_dir, &path, held)?;
        } else {
            walk(&path)?;
        }
    }
    Ok(())
}

fn walk(dir: &Path) -> Result<(), AccessError> {
    for entry in fs::read_dir(dir).map_err(denied(dir))? {
        let entry = entry.map_err(denied(dir))?;
        let path = entry.path();
        let meta = entry.metadata().map_err(denied(&path))?;
        if is_reparse(meta.file_attributes()) {
            return Err(AccessError::Link(path));
        }
        if meta.is_dir() {
            walk(&path)?;
        }
    }
    Ok(())
}

/// Opens `dir` and every directory below it so that none can be renamed away,
/// refusing reparse points. A directory is pinned before it is listed.
fn pin_tree(data_dir: &Path, dir: &Path, held: &mut Vec<File>) -> Result<(), AccessError> {
    let failed = |e: io::Error| match e.kind() {
        ErrorKind::NotFound => AccessError::NoServerData(data_dir.to_path_buf()),
        _ => AccessError::Access(dir.to_path_buf(), e),
    };
    let handle = OpenOptions::new()
        .read(true)
        // No delete sharing.
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(dir)
        .map_err(failed)?;
    let meta = handle.metadata().map_err(failed)?;
    if is_reparse(meta.file_attributes()) {
        return Err(AccessError::Link(dir.to_path_buf()));
    }
    if !meta.is_dir() {
        return Err(AccessError::NoServerData(data_dir.to_path_buf()));
    }
    held.push(handle);
    for entry in fs::read_dir(dir).map_err(failed)? {
        let entry = entry.map_err(failed)?;
        let path = entry.path();
        let meta = entry.metadata().map_err(denied(&path))?;
        if is_reparse(meta.file_attributes()) {
            return Err(AccessError::Link(path));
        }
        if meta.is_dir() {
            pin_tree(data_dir, &path, held)?;
        }
    }
    Ok(())
}

/// Refuses the entry `path` if it is a reparse point; it need not exist.
fn refuse_if_reparse(path: &Path) -> Result<(), AccessError> {
    match fs::symlink_metadata(path) {
        Ok(meta) if is_reparse(meta.file_attributes()) => {
            Err(AccessError::Link(path.to_path_buf()))
        }
        Err(e) if e.kind() != ErrorKind::NotFound => {
            Err(AccessError::Access(path.to_path_buf(), e))
        }
        _ => Ok(()),
    }
}

fn is_reparse(attributes: u32) -> bool {
    attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

fn denied(path: &Path) -> impl FnOnce(io::Error) -> AccessError + '_ {
    move |e| AccessError::Access(path.to_path_buf(), e)
}
