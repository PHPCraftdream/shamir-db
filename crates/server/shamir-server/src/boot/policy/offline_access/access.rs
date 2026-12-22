//! Which commands work in a data directory, and what they need before that.
//!
//! The data directory belongs to the server's account, which controls every
//! name in it. A command started with more rights must not be redirected by
//! them: on Unix it takes that account's identity, on Windows, where it
//! cannot, it refuses reparse points.

use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};

#[cfg(unix)]
use super::data_owner as platform;
#[cfg(windows)]
use super::reparse as platform;
use crate::server::Subcmd;

/// How a command uses a data directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DataUse<'a> {
    /// Works inside server data that must be there.
    Existing(&'a Path),
    /// Writes inside a data directory, which may not exist yet.
    Inside(&'a Path),
    /// Builds a data directory beside this one and swaps it in.
    Replace(&'a Path),
    /// Publishes a new data directory under this name.
    Create(&'a Path),
}

/// No catch-all: a new command has to say what it does here.
pub(crate) fn data_use<'a>(command: Option<&'a Subcmd>, data_dir: &'a Path) -> Option<DataUse<'a>> {
    match command? {
        // Reads a snapshot the owner of the target may not be able to read;
        // it stays root only where nobody else controls the target's parent.
        Subcmd::Restore { .. } => Some(DataUse::Replace(data_dir)),
        Subcmd::LogicalImport(args) => Some(DataUse::Create(&args.target)),
        Subcmd::ReleaseQuarantine { .. }
        | Subcmd::Doctor { .. }
        | Subcmd::LogicalExport(_)
        | Subcmd::ReplicationSeedExport { .. }
        | Subcmd::ReplicationSeedInstall { .. }
        | Subcmd::FormatMigrate(_)
        | Subcmd::AccessTree { connect: None, .. } => Some(DataUse::Inside(data_dir)),
        // `recover-superuser` enters by itself, after its privilege check.
        // `backup` writes nothing into the data directory, and its
        // destination need not be writable by the data's owner.
        Subcmd::RecoverSuperuser { .. }
        | Subcmd::Backup { .. }
        | Subcmd::AccessTree { .. }
        | Subcmd::ReplicationSeedVerify { .. }
        | Subcmd::BackupVerify { .. }
        | Subcmd::Shell
        | Subcmd::Service { .. }
        | Subcmd::Run { .. } => None,
    }
}

/// Why a command was not let into the data directory.
#[derive(Debug, thiserror::Error)]
pub enum AccessError {
    /// The directory holds no user directory and server metadata.
    #[error("no server data in {0}")]
    NoServerData(PathBuf),
    /// A link or reparse point where the command would work through it.
    #[error("{0} is a link; offline commands do not work through it")]
    Link(PathBuf),
    /// An entry could not be inspected.
    #[error("cannot open {0}: {1}")]
    Access(PathBuf, #[source] io::Error),
    /// Unix: no account can safely be chosen to work as.
    #[error("unsafe data ownership: {0}; fix owner and mode, then run again")]
    Ownership(&'static str),
    /// Unix: the identity of the data's owner could not be taken.
    #[error("could not take the identity of the data owner: {0}")]
    Identity(#[source] io::Error),
    /// Unix: a directory built as root could not be given to its owner.
    #[error("could not give {0} to the owner of the data: {1}")]
    HandOver(PathBuf, #[source] io::Error),
}

/// What an offline command holds while it works.
#[derive(Debug, Default)]
pub struct OfflineAccess {
    /// The identity taken in place of root's.
    pub(super) account: Option<(u32, u32)>,
    /// A directory root is about to build, and whom it has to belong to.
    pub(super) hand_over: Option<(PathBuf, u32, u32)>,
    /// Root builds a data directory that has no previous owner.
    pub(super) stays_roots: bool,
    /// The resolved directory of [`DataUse::Existing`].
    pub(super) dir: PathBuf,
    /// Windows: handles that keep checked directories in place.
    pub(super) _held: Vec<File>,
}

impl OfflineAccess {
    pub(crate) fn dir(&self) -> &Path {
        &self.dir
    }

    /// What the operator has to know before the command runs.
    pub fn notice(&self) -> Option<String> {
        if let Some((uid, gid)) = self.account {
            return Some(format!(
                "working as uid {uid}, gid {gid}, the owner of the data: every file named on the \
                 command line is opened with that account's rights"
            ));
        }
        if let Some((dir, uid, gid)) = &self.hand_over {
            return Some(format!(
                "{} will be given to uid {uid}, gid {gid}, the owner of the data it replaces",
                dir.display()
            ));
        }
        self.stays_roots.then(|| {
            "the new data directory will belong to root: give it to the server's account"
                .to_string()
        })
    }

    /// Call after the command succeeded.
    pub fn finish(&self) -> Result<(), AccessError> {
        #[cfg(unix)]
        if let Some((dir, uid, gid)) = &self.hand_over {
            platform::hand_over(dir, *uid, *gid)
                .map_err(|e| AccessError::HandOver(dir.clone(), e))?;
        }
        Ok(())
    }
}

/// Whether `path` is a directory with something in it.
pub(super) fn has_entries(path: &Path) -> bool {
    fs::read_dir(path).is_ok_and(|mut entries| entries.next().is_some())
}

/// Give up what the command does not need, before it opens anything.
pub(crate) fn enter(data_use: DataUse<'_>) -> Result<OfflineAccess, AccessError> {
    platform::enter(data_use)
}

/// [`enter`] for a parsed command line.
///
/// On Unix a root caller of a command that works in a data directory is left
/// running as that data's owner, all threads and for good.
pub fn enter_for_command(
    command: Option<&Subcmd>,
    data_dir: &Path,
) -> Result<OfflineAccess, AccessError> {
    match data_use(command, data_dir) {
        Some(data_use) => enter(data_use),
        None => Ok(OfflineAccess::default()),
    }
}
