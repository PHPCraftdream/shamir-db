//! Offline operator release of the post-restore credential quarantine.
//!
//! `restore::restore` quarantines every restored account, so neither SCRAM
//! nor auth-key login succeeds until an operator explicitly releases the
//! quarantine. This module is the audited offline entry point: it opens the
//! user directory (which fails while a server holds it), delegates the
//! release to `FjallUserDirectory::release_credential_quarantine` — which clears the quarantine, bumps the
//! credential epoch, raises the tickets floor and writes the audited
//! `ReleaseQuarantine` record atomically — and drops the directory handle
//! to release the fjall lock.

use std::path::Path;

/// Errors surfaced by the offline release path.
#[derive(Debug, thiserror::Error)]
pub enum QuarantineReleaseError {
    #[error("open users directory: {0}")]
    Open(#[from] fjall::Error),
    #[error("release credential quarantine: {0}")]
    Directory(#[from] shamir_connect::common::error::Error),
}

/// Release the post-restore credential quarantine of `username`. Returns
/// `Ok(true)` when the quarantine was cleared, `Ok(false)` when the account
/// was not quarantined (idempotent). The release is audited with `actor`.
pub fn release_restored_quarantine(
    users_dir: &Path,
    username: &str,
    actor: &str,
    now_ns: u64,
) -> Result<bool, QuarantineReleaseError> {
    let directory = crate::user_directory::FjallUserDirectory::open(users_dir)?;
    let released = directory.release_credential_quarantine(username, actor, now_ns)?;
    // Drop the handle before returning so the fjall lock is released even
    // though `directory`'s borrow lives only within this function anyway.
    drop(directory);
    Ok(released)
}
