//! One entry of the persisted list of data still to be removed.

use std::path::{Path, PathBuf};

use crate::types::value::QueryValue;

/// A repository directory, or one table store of the repository living there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::shamir_db) struct PendingRemoval {
    pub(super) dir: PathBuf,
    pub(super) store: Option<String>,
}

impl PendingRemoval {
    pub(super) fn directory(dir: PathBuf) -> Self {
        Self { dir, store: None }
    }

    pub(super) fn store(dir: PathBuf, store: String) -> Self {
        Self {
            dir,
            store: Some(store),
        }
    }

    /// `[dir]` or `[dir, store]`; under the data directory `dir` is relative,
    /// as in the catalogue, so a moved or restored directory keeps working.
    pub(super) fn encode(&self, root: Option<&Path>) -> QueryValue {
        let dir = match root.and_then(|root| self.dir.strip_prefix(root).ok()) {
            Some(rest) => rest
                .components()
                .map(|part| part.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/"),
            None => self.dir.to_string_lossy().into_owned(),
        };
        let mut parts = vec![QueryValue::Str(dir)];
        parts.extend(self.store.clone().map(QueryValue::Str));
        QueryValue::List(parts)
    }

    pub(super) fn decode(value: &QueryValue, root: Option<&Path>) -> Option<Self> {
        let parts = value.as_array()?;
        let dir = parts.first()?.as_str()?;
        let dir = match root {
            Some(root) if Path::new(dir).is_relative() => dir
                .split('/')
                .fold(root.to_path_buf(), |path, part| path.join(part)),
            _ => PathBuf::from(dir),
        };
        let store = match parts.get(1) {
            Some(store) => Some(store.as_str()?.to_string()),
            None => None,
        };
        Some(Self { dir, store })
    }
}
