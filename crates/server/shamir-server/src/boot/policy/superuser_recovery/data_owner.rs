//! Unix: root's rights are given up before anything in the data directory is
//! opened. Its owner controls every name in it, so whatever root did there by
//! name, that account could redirect.

use std::fs::{self, File, Metadata};
use std::io::{self, ErrorKind};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::ptr;

use super::command::RecoveryError;

/// Who controls one directory.
#[derive(Debug, Clone, Copy)]
pub(super) struct Owned {
    pub(super) uid: u32,
    pub(super) gid: u32,
    pub(super) mode: u32,
}

impl From<&Metadata> for Owned {
    fn from(meta: &Metadata) -> Self {
        Self {
            uid: meta.uid(),
            gid: meta.gid(),
            mode: meta.mode(),
        }
    }
}

impl Owned {
    /// Whether an account other than root can add or rename entries.
    fn open_to_others(self) -> bool {
        self.mode & 0o002 != 0 || (self.mode & 0o020 != 0 && self.gid != 0)
    }
}

/// The `(uid, gid)` of `users/`, which the work runs as. `None` only when the
/// data is root's own and nobody else can change it.
pub(super) fn choose_owner(
    data_dir: Owned,
    users: Owned,
    server_meta: Owned,
) -> Result<Option<(u32, u32)>, RecoveryError> {
    if users.uid != 0 {
        if data_dir.uid != 0 && data_dir.uid != users.uid {
            return Err(RecoveryError::Ownership(
                "the data directory and users/ have different owners",
            ));
        }
        return Ok(Some((users.uid, users.gid)));
    }
    if [data_dir, users, server_meta]
        .into_iter()
        .any(|dir| dir.uid != 0 || dir.open_to_others())
    {
        return Err(RecoveryError::Ownership(
            "users/ belongs to root, but the data is not root's alone",
        ));
    }
    Ok(None)
}

/// Refuses a linked `users/`, takes the data owner's identity and returns the
/// resolved data directory to work in.
pub(super) fn enter(data_dir: &Path) -> Result<(PathBuf, Vec<File>), RecoveryError> {
    let failed = |path: &Path, e: io::Error| match e.kind() {
        ErrorKind::NotFound => RecoveryError::NoServerData(data_dir.to_path_buf()),
        _ => RecoveryError::Access(path.to_path_buf(), e),
    };
    let root = fs::canonicalize(data_dir).map_err(|e| failed(data_dir, e))?;
    let dir = fs::metadata(&root).map_err(|e| failed(&root, e))?;
    let users_path = root.join("users");
    let users = fs::symlink_metadata(&users_path).map_err(|e| failed(&users_path, e))?;
    if users.is_symlink() {
        return Err(RecoveryError::Link(users_path));
    }
    let meta_path = root.join("server_meta");
    let server_meta = fs::metadata(&meta_path).map_err(|e| failed(&meta_path, e))?;
    if !users.is_dir() || !server_meta.is_dir() {
        return Err(RecoveryError::NoServerData(data_dir.to_path_buf()));
    }
    // Only root can take another identity; anyone else has nothing to give up.
    // SAFETY: `geteuid` has no preconditions.
    if unsafe { libc::geteuid() } == 0 {
        let owner = choose_owner((&dir).into(), (&users).into(), (&server_meta).into())?;
        if let Some((uid, gid)) = owner {
            become_user(uid, gid).map_err(RecoveryError::Identity)?;
        }
    }
    Ok((root, Vec::new()))
}

/// Takes the account's identity and groups, for good and for every thread:
/// unlike the raw system calls, the C library applies these to the whole
/// process. `dir_gid` is the group of an id without a password entry.
fn become_user(uid: u32, dir_gid: u32) -> io::Result<()> {
    let mut buffer = vec![libc::c_char::default(); 16 * 1024];
    // SAFETY: `passwd` is plain data that the call below overwrites.
    let mut entry: libc::passwd = unsafe { std::mem::zeroed() };
    let mut found = ptr::null_mut();
    // SAFETY: the pointers are valid for the call, `buffer` comes with its
    // length.
    let status = unsafe {
        libc::getpwuid_r(
            uid,
            &mut entry,
            buffer.as_mut_ptr(),
            buffer.len(),
            &mut found,
        )
    };
    if status != 0 {
        return Err(io::Error::from_raw_os_error(status));
    }
    let gid = if found.is_null() {
        // SAFETY: one id is read from `dir_gid`.
        succeeded(unsafe { libc::setgroups(1, &dir_gid) })?;
        dir_gid
    } else {
        // SAFETY: `pw_name` is a NUL-terminated string inside `buffer`.
        succeeded(unsafe { libc::initgroups(entry.pw_name, entry.pw_gid as _) })?;
        entry.pw_gid
    };
    // The groups go first: without root they can no longer be changed.
    // SAFETY: no pointers.
    succeeded(unsafe { libc::setgid(gid) })?;
    // SAFETY: no pointers.
    succeeded(unsafe { libc::setuid(uid) })?;
    // SAFETY: no pointers, no preconditions.
    let ids = unsafe {
        [
            libc::getuid(),
            libc::geteuid(),
            libc::getgid(),
            libc::getegid(),
        ]
    };
    // SAFETY: no pointers; it must fail now.
    if ids != [uid, uid, gid, gid] || unsafe { libc::setuid(0) } == 0 {
        return Err(io::Error::other("root's rights were not given up"));
    }
    Ok(())
}

fn succeeded(status: libc::c_int) -> io::Result<()> {
    if status == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}
