//! Reading a source that another account may rearrange: a snapshot, a data
//! directory, an artifact. The source is resolved once; every file and
//! directory of it is then opened name by name through directory handles,
//! following no link at any depth.

use std::ffi::OsString;
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};

#[cfg(unix)]
use super::unix as platform;
#[cfg(windows)]
use super::windows as platform;

/// What one entry of a listed directory is; a link is [`EntryKind::Other`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EntryKind {
    Dir,
    File,
    Other,
}

/// `path` as the source of a copy. A link on the way is followed only if
/// nobody but root or the caller could have put it there (Unix); on Windows
/// the entry itself must not be a reparse point.
pub(crate) fn resolve_source(path: &Path) -> io::Result<PathBuf> {
    platform::resolve_source(path)
}

/// Opens the regular file at the resolved `path`, following no link.
pub(crate) fn open_strict(path: &Path) -> io::Result<File> {
    platform::open_strict(path)
}

/// Lists the directory at the resolved `path`, following no link.
pub(crate) fn list_strict(path: &Path) -> io::Result<Vec<(OsString, EntryKind)>> {
    platform::list_strict(path)
}

/// [`open_strict`] of the source file `path`.
pub fn open_source_file(path: &Path) -> io::Result<File> {
    open_strict(&resolve_source(path)?)
}

/// The refusal of anything that is not what the walk may open. It names
/// nothing: the entry may not be the caller's to see.
pub(super) fn refused() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "refusing a source entry that is a link or not a regular file",
    )
}
