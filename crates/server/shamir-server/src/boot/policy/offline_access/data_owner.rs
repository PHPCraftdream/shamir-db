//! Unix: root's rights are given up before anything in the data directory is
//! opened. Its owner controls every name in it, so whatever root did there by
//! name, that account could redirect.

use std::fs::{self, Metadata};
use std::io::{self, ErrorKind};
use std::os::unix::fs::{lchown, MetadataExt};
use std::path::{Path, PathBuf};
use std::ptr;

use super::access::{has_entries, AccessError, DataUse, OfflineAccess};

/// A `(uid, gid)` other than root's.
pub(super) type Account = (u32, u32);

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

    fn account(self) -> Option<Account> {
        (self.uid != 0).then_some((self.uid, self.gid))
    }
}

/// The `(uid, gid)` of `users/`, which the work runs as. `None` only when the
/// data is root's own and nobody else can change it.
pub(super) fn choose_owner(
    data_dir: Owned,
    users: Owned,
    server_meta: Owned,
) -> Result<Option<Account>, AccessError> {
    if users.uid != 0 {
        if data_dir.uid != 0 && data_dir.uid != users.uid {
            return Err(AccessError::Ownership(
                "the data directory and users/ have different owners",
            ));
        }
        return Ok(Some((users.uid, users.gid)));
    }
    if [data_dir, users, server_meta]
        .into_iter()
        .any(|dir| dir.uid != 0 || dir.open_to_others())
    {
        return Err(AccessError::Ownership(
            "users/ belongs to root, but the data is not root's alone",
        ));
    }
    Ok(None)
}

/// The account that can rename what lies below the last of `chain`, the
/// directories from `/` down; `None`: only root can.
pub(super) fn holder(chain: &[Owned]) -> Result<Option<Account>, AccessError> {
    let mut holder: Option<Account> = None;
    for (depth, dir) in chain.iter().enumerate() {
        if let Some((uid, gid)) = dir.account() {
            if holder.is_some_and(|(held, _)| held != uid) {
                return Err(AccessError::Ownership(
                    "the path lies in directories of several accounts",
                ));
            }
            holder = Some((uid, gid));
        } else if dir.open_to_others() && (depth + 1 == chain.len() || dir.mode & 0o1000 == 0) {
            // A sticky directory protects the entries already in it only.
            return Err(AccessError::Ownership(
                "others can create or rename entries on the way to the data",
            ));
        }
    }
    Ok(holder)
}

/// Whom a swapped-in data directory is built by, and whom it is handed to,
/// given who holds its parent and whose data it replaces.
pub(super) fn plan_replace(
    parent: Option<Account>,
    data: Option<Account>,
) -> Result<(Option<Account>, Option<Account>), AccessError> {
    match (parent, data) {
        (None, data) => Ok((None, data)),
        (Some(parent), Some(data)) if parent.0 != data.0 => Err(AccessError::Ownership(
            "the data directory and the directory it lies in have different owners",
        )),
        (parent, _) => Ok((parent, None)),
    }
}

fn denied(path: &Path) -> impl FnOnce(io::Error) -> AccessError + '_ {
    move |e| AccessError::Access(path.to_path_buf(), e)
}

fn owned(path: &Path) -> Result<Owned, AccessError> {
    let meta = fs::metadata(path).map_err(denied(path))?;
    Ok((&meta).into())
}

/// `dir`, resolved, and everything above it, from `/` down.
fn chain(dir: &Path) -> Result<Vec<Owned>, AccessError> {
    let mut chain = dir.ancestors().map(owned).collect::<Result<Vec<_>, _>>()?;
    chain.reverse();
    Ok(chain)
}

/// The nearest directory of `path` that exists, resolved.
fn nearest_existing(path: &Path) -> Result<PathBuf, AccessError> {
    let absolute = std::path::absolute(path).map_err(denied(path))?;
    let existing = absolute.ancestors().find(|p| p.exists());
    fs::canonicalize(existing.unwrap_or(Path::new("/"))).map_err(denied(path))
}

/// Root follows a link on the way only if nobody but the account it is about
/// to become could have put it there.
fn refuse_planted_links(path: &Path, work_as: Option<Account>) -> Result<(), AccessError> {
    let absolute = std::path::absolute(path).map_err(denied(path))?;
    for entry in absolute.ancestors() {
        if !fs::symlink_metadata(entry).is_ok_and(|meta| meta.is_symlink()) {
            continue;
        }
        let Some(parent) = entry.parent() else {
            continue;
        };
        let parent = fs::canonicalize(parent).map_err(denied(parent))?;
        let planted = match holder(&chain(&parent)?) {
            Ok(by) => by.is_some_and(|(uid, _)| work_as.map(|account| account.0) != Some(uid)),
            Err(_) => true,
        };
        if planted {
            return Err(AccessError::Link(entry.to_path_buf()));
        }
    }
    Ok(())
}

/// The metadata of an entry that need not exist, without following it.
fn entry(path: &Path) -> Result<Option<Metadata>, AccessError> {
    match fs::symlink_metadata(path) {
        Ok(meta) => Ok(Some(meta)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(AccessError::Access(path.to_path_buf(), e)),
    }
}

/// Whose an existing data directory is.
fn data_account(dir: &Path) -> Result<Option<Account>, AccessError> {
    let users = entry(&dir.join("users"))?.and_then(|meta| Owned::from(&meta).account());
    Ok(users.or(owned(dir)?.account()))
}

/// The account to work inside the existing data directory `root` as.
fn inside_account(root: &Path) -> Result<Option<Account>, AccessError> {
    let dir = owned(root)?;
    let users_path = root.join("users");
    if let Some(users) = entry(&users_path)? {
        if users.is_symlink() {
            return Err(AccessError::Link(users_path));
        }
        let meta_path = root.join("server_meta");
        let server_meta = match entry(&meta_path)? {
            Some(_) => owned(&meta_path)?,
            None => dir,
        };
        return choose_owner(dir, (&users).into(), server_meta);
    }
    if let Some(account) = dir.account() {
        return Ok(Some(account));
    }
    let mut shared = dir.open_to_others();
    for child in fs::read_dir(root).map_err(denied(root))? {
        let path = child.map_err(denied(root))?.path();
        let meta = fs::symlink_metadata(&path).map_err(denied(&path))?;
        let child = Owned::from(&meta);
        shared |= meta.is_dir() && (child.uid != 0 || child.open_to_others());
    }
    if shared {
        return Err(AccessError::Ownership(
            "the data directory belongs to root, but the data is not root's alone",
        ));
    }
    Ok(None)
}

/// Root keeps root for existing data only if no one else can swap it away.
/// The directory itself ends the chain: a sticky parent protects it.
fn require_roots_path(root: &Path) -> Result<(), AccessError> {
    match holder(&chain(root)?)? {
        None => Ok(()),
        Some(_) => Err(AccessError::Ownership(
            "the data is root's, but a directory above it is not",
        )),
    }
}

pub(super) fn enter(data_use: DataUse<'_>) -> Result<OfflineAccess, AccessError> {
    // SAFETY: `geteuid` has no preconditions.
    enter_as(data_use, unsafe { libc::geteuid() }, become_user)
}

/// [`enter`] for the effective user `euid`, taking identities with `become_to`.
pub(super) fn enter_as(
    data_use: DataUse<'_>,
    euid: u32,
    become_to: impl FnOnce(u32, u32) -> io::Result<()>,
) -> Result<OfflineAccess, AccessError> {
    let mut access = OfflineAccess::default();
    // Only root can take another identity; anyone else has nothing to give up.
    let (path, work_as) = match data_use {
        DataUse::Existing(data_dir) => {
            let root = server_data(data_dir)?;
            access.dir = root.clone();
            if euid != 0 {
                return Ok(access);
            }
            let users = root.join("users");
            let work_as = choose_owner(
                owned(&root)?,
                owned(&users)?,
                owned(&root.join("server_meta"))?,
            )?;
            if work_as.is_none() {
                require_roots_path(&root)?;
            }
            (data_dir, work_as)
        }
        _ if euid != 0 => return Ok(access),
        DataUse::Inside(data_dir) => (data_dir, inside(data_dir, &mut access)?),
        DataUse::Create(target) if has_entries(target) => (target, inside(target, &mut access)?),
        DataUse::Create(target) | DataUse::Replace(target) => {
            (target, beside(target, &mut access)?)
        }
    };
    refuse_planted_links(path, work_as)?;
    if let Some((uid, gid)) = work_as {
        become_to(uid, gid).map_err(AccessError::Identity)?;
        access.account = work_as;
    }
    Ok(access)
}

/// The resolved data directory, which has to hold server data; a linked
/// `users/` is refused for anyone.
fn server_data(data_dir: &Path) -> Result<PathBuf, AccessError> {
    let failed = |path: &Path, e: io::Error| match e.kind() {
        ErrorKind::NotFound => AccessError::NoServerData(data_dir.to_path_buf()),
        _ => AccessError::Access(path.to_path_buf(), e),
    };
    let root = fs::canonicalize(data_dir).map_err(|e| failed(data_dir, e))?;
    let users_path = root.join("users");
    let users = fs::symlink_metadata(&users_path).map_err(|e| failed(&users_path, e))?;
    if users.is_symlink() {
        return Err(AccessError::Link(users_path));
    }
    let meta_path = root.join("server_meta");
    let server_meta = fs::metadata(&meta_path).map_err(|e| failed(&meta_path, e))?;
    if !users.is_dir() || !server_meta.is_dir() {
        return Err(AccessError::NoServerData(data_dir.to_path_buf()));
    }
    Ok(root)
}

fn inside(data_dir: &Path, access: &mut OfflineAccess) -> Result<Option<Account>, AccessError> {
    if data_dir.exists() {
        let root = fs::canonicalize(data_dir).map_err(denied(data_dir))?;
        let work_as = inside_account(&root)?;
        if work_as.is_none() {
            require_roots_path(&root)?;
        }
        return Ok(work_as);
    }
    let work_as = holder(&chain(&nearest_existing(data_dir)?)?)?;
    access.stays_roots = work_as.is_none();
    Ok(work_as)
}

/// For a command that works in the parent of `target`.
fn beside(target: &Path, access: &mut OfflineAccess) -> Result<Option<Account>, AccessError> {
    let resolved = match fs::canonicalize(target) {
        Ok(path) => path,
        Err(e) if e.kind() == ErrorKind::NotFound => {
            std::path::absolute(target).map_err(denied(target))?
        }
        Err(e) => return Err(AccessError::Access(target.to_path_buf(), e)),
    };
    let parent = resolved.parent().unwrap_or(&resolved);
    let parent = holder(&chain(&nearest_existing(parent)?)?)?;
    let data = if resolved.exists() {
        data_account(&resolved)?
    } else {
        None
    };
    let (work_as, hand_over) = plan_replace(parent, data)?;
    access.stays_roots = work_as.is_none() && hand_over.is_none();
    access.hand_over = hand_over.map(|(uid, gid)| (resolved, uid, gid));
    Ok(work_as)
}

/// Gives the tree root has built to `uid`, contents first: until a directory
/// is handed over only root can change the names in it.
pub(super) fn hand_over(path: &Path, uid: u32, gid: u32) -> io::Result<()> {
    if fs::symlink_metadata(path)?.is_dir() {
        for child in fs::read_dir(path)? {
            hand_over(&child?.path(), uid, gid)?;
        }
    }
    lchown(path, Some(uid), Some(gid))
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
