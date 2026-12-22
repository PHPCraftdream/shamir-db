//! Server-facing restore: a read-only liveness probe before the swap, the
//! server audit entry after it.

pub use shamir_sync::restore::*;

use std::io::ErrorKind;
use std::path::Path;

use serde::Serialize;
use shamir_connect::common::time::UnixNanos;
use shamir_sync::durability::maintenance_lock::open_to_probe;
use shamir_sync::format_stamp::{inspect_gate, EpochPolicy, StampError};

use crate::offline_access::{AuditRecordError, OfflineAudit};

/// Why a completed restore is not in the server's audit log. The restored data
/// is in place all the same, and its log is as the snapshot had it.
#[derive(Debug, thiserror::Error)]
pub enum RestoreRecordError {
    /// The snapshot has no `server_meta/`.
    #[error("the snapshot holds no server metadata, so there is no audit chain key")]
    NoServerMeta,
    /// The restored directory could not be locked.
    #[error("data directory lock: {0}")]
    Lock(#[from] std::io::Error),
    /// This binary must not write the restored directory's format.
    #[error("data directory format: {0}")]
    Format(#[from] StampError),
    /// The system clock could not produce a timestamp.
    #[error("system clock unavailable")]
    Clock,
    /// The snapshot's audit log is broken, or did not take the entry.
    #[error("server audit log: {0}")]
    Audit(#[from] AuditRecordError),
}

/// Details of the server audit entry.
#[derive(Serialize)]
struct RestoreDetails<'a> {
    snapshot: &'a str,
    files_restored: u64,
    users_quarantined: usize,
}

/// Restore `from` into `data_dir` with a read-only liveness probe unless forced.
/// Pre-publication refusals preserve the target byte-for-byte; swap failure
/// variants are separate, and `SwapPartialFailure` may leave the path absent.
/// A restore that could not be audited is logged and still succeeds.
pub fn restore(from: &Path, data_dir: &Path, force: bool) -> Result<RestoreReport, RestoreError> {
    let (report, unrecorded) = restore_with_record(from, data_dir, force)?;
    if let Some(why) = unrecorded {
        tracing::warn!(%why, "restore is not in the server audit log");
    }
    Ok(report)
}

/// [`restore`], telling the caller why the server audit log has no entry.
pub fn restore_with_record(
    from: &Path,
    data_dir: &Path,
    force: bool,
) -> Result<(RestoreReport, Option<RestoreRecordError>), RestoreError> {
    let report = restore_with_probe(from, data_dir, force, probe_target_stopped_read_only)?;
    // After the swap: the entry continues the chain of the restored log. A
    // failure cannot undo the restore, so it is reported instead.
    let unrecorded = record(from, data_dir, &report).err();
    Ok((report, unrecorded))
}

/// Chains a `restore` entry to the restored audit log. A log that does not
/// verify is left untouched: an entry would not mend it, and the server
/// refuses to start on it.
fn record(from: &Path, data_dir: &Path, report: &RestoreReport) -> Result<(), RestoreRecordError> {
    if !data_dir.join("server_meta").is_dir() {
        return Err(RestoreRecordError::NoServerMeta);
    }
    let _lock = crate::maintenance_lock::acquire(data_dir)?;
    inspect_gate(data_dir, &EpochPolicy::compiled())?;
    let now_ns = UnixNanos::try_now().map_err(|_| RestoreRecordError::Clock)?;
    let Some(audit) = OfflineAudit::open_in(data_dir)? else {
        return Err(RestoreRecordError::NoServerMeta);
    };
    let snapshot = from.file_name().unwrap_or_default().to_string_lossy();
    let details = RestoreDetails {
        snapshot: &snapshot,
        files_restored: report.files_restored,
        users_quarantined: report.users_invalidated,
    };
    audit.append("restore", "", &details, now_ns.0)?;
    Ok(())
}

/// Probe server lock artifacts using read-only handles; never initialize
/// metadata. A lock that is a link, a FIFO or anything else is refused.
fn probe_target_stopped_read_only(data_dir: &Path) -> Result<(), RestoreError> {
    const LOCK_FILES: [&str; 3] = [
        ".shamir.lock",
        "server_meta/lock",
        "shamir_db_meta.redb/lock",
    ];
    let mut held = Vec::new();
    for relative in LOCK_FILES {
        let path = data_dir.join(relative);
        let file = match open_to_probe(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(error) => return Err(RestoreError::Io(error)),
        };
        match file.try_lock_shared() {
            Ok(()) => held.push(file),
            Err(std::fs::TryLockError::WouldBlock) => {
                return Err(RestoreError::ServerRunning(data_dir.to_path_buf()))
            }
            Err(std::fs::TryLockError::Error(error)) => return Err(RestoreError::Io(error)),
        }
    }
    drop(held);
    Ok(())
}
