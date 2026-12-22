use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use shamir_engine::db_instance::replay_to::{DroppedTable, ReplayScope};
use shamir_types::types::record_id::RecordId;

use crate::types::value::QueryValue;
use crate::{DbError, DbResult};

use super::super::settings::{DROPPED_TABLES, PENDING_REMOVALS};
use super::super::SystemStore;

pub(crate) fn table_config_from_catalogue_record(
    name: &str,
    record: &QueryValue,
) -> DbResult<crate::engine::table::TableConfig> {
    let mut config = crate::engine::table::TableConfig::new(name);
    if record.get("enable_indexes").and_then(QueryValue::as_bool) == Some(true) {
        config = config.with_indexes();
    }
    if let Some(value) = record.get("store_id") {
        let raw = value
            .as_str()
            .ok_or_else(|| DbError::Internal("invalid table store_id type".into()))?;
        config = config.with_store_id(
            raw.parse::<RecordId>()
                .map_err(|error| DbError::Internal(format!("invalid table store_id: {error}")))?,
        );
    }
    for (key, field_name) in [
        ("rename_from", "rename_from"),
        ("rename_from_store_id", "rename_from_store_id"),
    ] {
        if let Some(value) = record.get(key) {
            let text = value
                .as_str()
                .ok_or_else(|| DbError::Internal(format!("invalid table {field_name} type")))?;
            if key == "rename_from_store_id" {
                text.parse::<RecordId>().map_err(|error| {
                    DbError::Internal(format!("invalid table rename_from_store_id: {error}"))
                })?;
            }
        }
    }
    Ok(config)
}

/// Catalogue paths of the repository directories recorded for removal. A
/// captured repository listed here was dropped while the backup ran.
pub async fn load_dropped_repo_paths(store: &SystemStore) -> DbResult<BTreeSet<String>> {
    Ok(store
        .load_drop_list(PENDING_REMOVALS)
        .await?
        .iter()
        .filter_map(|item| match item.as_array()?.as_slice() {
            [dir] => dir.as_str().map(str::to_string),
            _ => None,
        })
        .collect())
}

/// `[repository path, name, store id or "", upto, earlier upto]`.
fn encode_dropped(path: &str, table: &DroppedTable) -> QueryValue {
    let store_id = table.store_id.map(|id| id.to_string()).unwrap_or_default();
    QueryValue::List(vec![
        QueryValue::Str(path.to_string()),
        QueryValue::Str(table.name.clone()),
        QueryValue::Str(store_id),
        QueryValue::Int(table.upto as i64),
        QueryValue::Int(table.earlier_upto as i64),
    ])
}

fn decode_dropped(value: &QueryValue) -> Option<(String, DroppedTable)> {
    let [path, name, store_id, upto, earlier] = value.as_array()?.as_slice() else {
        return None;
    };
    let store_id = match store_id.as_str()? {
        "" => None,
        id => Some(id.parse::<RecordId>().ok()?),
    };
    let version = |value: &QueryValue| match value {
        QueryValue::Int(version) => u64::try_from(*version).ok(),
        _ => None,
    };
    let table = DroppedTable {
        name: name.as_str()?.to_string(),
        store_id,
        upto: version(upto)?,
        earlier_upto: version(earlier)?,
    };
    Some((path.as_str()?.to_string(), table))
}

impl SystemStore {
    async fn dropped_tables(&self) -> DbResult<Vec<(String, DroppedTable)>> {
        Ok(self
            .load_drop_list(DROPPED_TABLES)
            .await?
            .iter()
            .filter_map(decode_dropped)
            .collect())
    }

    async fn save_dropped_tables(&self, tables: &[(String, DroppedTable)]) -> DbResult<()> {
        let items = tables
            .iter()
            .map(|(path, table)| encode_dropped(path, table))
            .collect();
        self.save_drop_list(DROPPED_TABLES, items).await
    }

    /// Remember a table dropped from a disk repository: its journal may still
    /// carry it. The caller serializes these updates.
    pub(in crate::shamir_db) async fn record_dropped_table(
        &self,
        (db_name, repo_name): (&str, &str),
        name: &str,
        store_id: Option<RecordId>,
        upto: u64,
    ) -> DbResult<()> {
        let rows = self.load_raw_repositories().await?;
        let Some(path) = rows
            .iter()
            .find(|row| {
                row["db_name"].as_str() == Some(db_name)
                    && row["repo_name"].as_str() == Some(repo_name)
            })
            .and_then(|row| row["path"].as_str())
        else {
            return Ok(());
        };
        let mut tables = self.dropped_tables().await?;
        let mut table = DroppedTable {
            name: name.to_string(),
            store_id,
            upto,
            earlier_upto: 0,
        };
        if let Some(at) = tables
            .iter()
            .position(|(other, old)| other == path && old.name == name)
        {
            let (_, old) = tables.swap_remove(at);
            table.earlier_upto = if old.store_id == store_id {
                old.earlier_upto
            } else {
                old.upto.max(old.earlier_upto)
            };
            table.upto = upto.max(old.upto);
        }
        tables.push((path.to_string(), table));
        self.save_dropped_tables(&tables).await
    }

    /// The directory is gone, and the journal with it.
    pub(in crate::shamir_db) async fn forget_dropped_tables(&self, dir: &Path) -> DbResult<()> {
        let resolve = |path: &str| match self.base_dir.as_deref() {
            Some(base) if Path::new(path).is_relative() => path
                .split('/')
                .fold(base.to_path_buf(), |path, part| path.join(part)),
            _ => PathBuf::from(path),
        };
        let mut tables = self.dropped_tables().await?;
        let before = tables.len();
        tables.retain(|(path, _)| resolve(path) != dir);
        if tables.len() == before {
            return Ok(());
        }
        self.save_dropped_tables(&tables).await
    }
}

/// Derive the [`ReplayScope`] of every captured `(db, repo)` key from the
/// system catalogue, exactly the way normal boot does: one `load_tables`
/// pass over the catalogue, decoded by the same
/// `table_config_from_catalogue_record` boot uses (physical store ids,
/// index flag, rename metadata validation). No user store is opened.
///
/// `captured` maps each `(db, repo)` to the manifest's canonical
/// forward-slash repository path. Before any scope is derived, the raw
/// repository catalogue is checked: a captured repository whose raw
/// `path` does not exactly equal the expected path would not relocate to
/// the staged directory on the later swap, so the mismatch fails closed
/// and names the repository. A captured repository with no catalogue row
/// at all is the design's Q9 dropped-after-capture orphan and is
/// tolerated (empty scope).
///
/// Captured keys with zero catalogue table rows map to an empty scope.
/// Ordinary rows of non-captured repositories are ignored. A corrupted
/// row fails closed and names the owning repository: a table row without
/// a table name, or without its `db_name` / `repo_name` route (the
/// catalogue schema has no known rows without them); decoder failures
/// carry the owning `(db, repo)` context.
pub async fn load_replay_scopes(
    store: &SystemStore,
    captured: &BTreeMap<(&str, &str), &str>,
) -> DbResult<BTreeMap<(String, String), ReplayScope>> {
    // Preallocate every captured key (borrowed, no per-row allocation) so
    // repos without table rows still come back with an (empty) scope.
    let mut configs_by_repo: BTreeMap<(&str, &str), Vec<crate::engine::table::TableConfig>> =
        captured
            .keys()
            .copied()
            .map(|key| (key, Vec::new()))
            .collect();
    // Relocation gate: the raw (catalogue-form) repository path of every
    // captured repo must equal the manifest's expected path, or the later
    // swap would not relocate the staged copy.
    for record in store.load_raw_repositories().await? {
        let db = record["db_name"].as_str().ok_or_else(|| {
            DbError::Internal(
                "corrupt repository catalogue: repository row is missing db_name".to_string(),
            )
        })?;
        let repo = record["repo_name"].as_str().ok_or_else(|| {
            DbError::Internal(
                "corrupt repository catalogue: repository row is missing repo_name".to_string(),
            )
        })?;
        if let Some(expected_path) = captured.get(&(db, repo)) {
            let actual_path = record["path"].as_str().ok_or_else(|| {
                DbError::Internal(format!(
                    "repository ('{db}', '{repo}') is captured but its catalogue row has no path"
                ))
            })?;
            if actual_path != *expected_path {
                return Err(DbError::Internal(format!(
                    "repository ('{db}', '{repo}') catalogue path {actual_path:?} does not match the captured path {expected_path:?}"
                )));
            }
        }
    }
    let records = store.load_tables().await?;
    for record in &records {
        let db = record["db_name"].as_str().ok_or_else(|| {
            DbError::Internal("corrupt table catalogue: table row is missing db_name".to_string())
        })?;
        let repo = record["repo_name"].as_str().ok_or_else(|| {
            DbError::Internal("corrupt table catalogue: table row is missing repo_name".to_string())
        })?;
        let Some(configs) = configs_by_repo.get_mut(&(db, repo)) else {
            continue;
        };
        let Some(name) = record["table_name"].as_str() else {
            return Err(DbError::Internal(format!(
                "corrupt table catalogue: repository ('{db}', '{repo}') has a table row without a table name"
            )));
        };
        configs.push(
            table_config_from_catalogue_record(name, record).map_err(|error| {
                DbError::Internal(format!(
                    "table '{name}' of repository ('{db}', '{repo}'): {error}"
                ))
            })?,
        );
    }
    let dropped = store.dropped_tables().await?;
    Ok(configs_by_repo
        .into_iter()
        .map(|((db, repo), configs)| {
            let path = captured.get(&(db, repo)).copied();
            let tables = dropped
                .iter()
                .filter(|(dropped_path, _)| Some(dropped_path.as_str()) == path)
                .map(|(_, table)| table.clone())
                .collect();
            (
                (db.to_string(), repo.to_string()),
                ReplayScope::new(configs).with_dropped(tables),
            )
        })
        .collect())
}
