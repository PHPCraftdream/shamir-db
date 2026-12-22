//! Windows: the rights cannot be given up, so the entries the command works
//! through must not be reparse points, and must stay that way meanwhile.

use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_SHARE_READ, FILE_SHARE_WRITE,
};

use super::command::RecoveryError;

/// Refuses a linked `users/`, `server_meta/` or lock file. The returned
/// handles keep the two directories from being renamed away while held.
pub(super) fn enter(data_dir: &Path) -> Result<(PathBuf, Vec<File>), RecoveryError> {
    let failed = |path: &Path, e: io::Error| match e.kind() {
        ErrorKind::NotFound => RecoveryError::NoServerData(data_dir.to_path_buf()),
        _ => RecoveryError::Access(path.to_path_buf(), e),
    };
    let mut held = Vec::new();
    for name in ["users", "server_meta"] {
        let path = data_dir.join(name);
        let store = OpenOptions::new()
            .read(true)
            // No delete sharing.
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(&path)
            .map_err(|e| failed(&path, e))?;
        let meta = store.metadata().map_err(|e| failed(&path, e))?;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(RecoveryError::Link(path));
        }
        if !meta.is_dir() {
            return Err(RecoveryError::NoServerData(data_dir.to_path_buf()));
        }
        held.push(store);
    }
    let lock = data_dir.join(".shamir.lock");
    match fs::symlink_metadata(&lock) {
        Ok(meta) if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 => {
            Err(RecoveryError::Link(lock))
        }
        Err(e) if e.kind() != ErrorKind::NotFound => Err(RecoveryError::Access(lock, e)),
        _ => Ok((data_dir.to_path_buf(), held)),
    }
}
