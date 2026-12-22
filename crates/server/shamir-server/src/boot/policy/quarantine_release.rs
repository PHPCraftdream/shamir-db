//! Offline operator release of the restore credential quarantine.
//!
//! Runs with the server stopped: it takes the data-dir maintenance lock
//! (refusing when a live server holds it), then delegates the audited
//! release to [`shamir_server_security::auth_keys::release_restored_quarantine`].

use std::path::{Path, PathBuf};

use shamir_connect::common::time::UnixNanos;

/// Arguments for one offline quarantine release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuarantineReleaseArgs {
    /// Account whose restored credentials become usable again.
    pub user: String,
    /// Audit actor recorded with the release.
    pub actor: String,
}

/// Outcome of one offline quarantine release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuarantineReleaseReport {
    /// Account the release ran against.
    pub user: String,
    /// `true` when the quarantine was cleared; `false` when it was
    /// already released (idempotent no-op).
    pub released: bool,
}

/// Offline release failures.
#[derive(Debug, thiserror::Error)]
pub enum ReleaseError {
    /// A live server appears to hold the data-dir maintenance lock.
    #[error("server appears to be running against data dir {0}")]
    Locked(PathBuf),
    /// Unexpected maintenance-lock acquisition failure.
    #[error("maintenance lock: {0}")]
    Lock(#[from] std::io::Error),
    /// The system clock could not produce a timestamp.
    #[error("system clock unavailable")]
    Clock,
    /// `--user` or `--actor` was empty.
    #[error("empty user or actor")]
    EmptyArgument,
    /// The audited directory release failed.
    #[error("credential release: {0}")]
    Release(#[from] shamir_server_security::auth_keys::QuarantineReleaseError),
}

/// Release the post-restore credential quarantine of `args.user` in the
/// stopped server's data directory, audited with `args.actor`.
pub fn run(
    data_dir: &Path,
    args: &QuarantineReleaseArgs,
) -> Result<QuarantineReleaseReport, ReleaseError> {
    if args.user.is_empty() || args.actor.is_empty() {
        return Err(ReleaseError::EmptyArgument);
    }
    // Hold the maintenance lock across the whole release: refuses when a
    // live server holds it, and keeps offline writers serialized.
    let _lock = shamir_sync::durability::maintenance_lock::acquire_with(data_dir, |_| {
        ReleaseError::Locked(data_dir.to_path_buf())
    })?;
    let now_ns = UnixNanos::try_now().map_err(|_| ReleaseError::Clock)?;
    let released = shamir_server_security::auth_keys::release_restored_quarantine(
        &data_dir.join("users"),
        &args.user,
        &args.actor,
        now_ns.0,
    )?;
    Ok(QuarantineReleaseReport {
        user: args.user.clone(),
        released,
    })
}
