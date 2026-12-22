//! Database and repository renames move catalogue rows one by one. The names
//! are recorded durably first, so a start after a crash finishes the move, or
//! forgets it when nothing was moved.

use crate::access::ResourceMeta;
use crate::shamir_db::repo_durability::durability_from_record;
use crate::shamir_db::shamir_db::ShamirDb;
use crate::shamir_db::system_store::PENDING_RENAMES;
use crate::types::value::QueryValue;
use crate::{DbError, DbResult};

/// A rename under way. `db` is `None` for the rename of a database.
pub(in crate::shamir_db::shamir_db::db) struct PendingRename {
    db: Option<String>,
    from: String,
    to: String,
}

impl PendingRename {
    pub(in crate::shamir_db::shamir_db::db) fn database(from: &str, to: &str) -> Self {
        Self {
            db: None,
            from: from.to_string(),
            to: to.to_string(),
        }
    }

    pub(in crate::shamir_db::shamir_db::db) fn repository(db: &str, from: &str, to: &str) -> Self {
        Self {
            db: Some(db.to_string()),
            from: from.to_string(),
            to: to.to_string(),
        }
    }

    // `[db or "", from, to]`; a database name is never empty.
    fn encode(&self) -> QueryValue {
        QueryValue::List(vec![
            QueryValue::Str(self.db.clone().unwrap_or_default()),
            QueryValue::Str(self.from.clone()),
            QueryValue::Str(self.to.clone()),
        ])
    }

    fn decode(value: &QueryValue) -> Option<Self> {
        let [db, from, to] = value.as_array()?.as_slice() else {
            return None;
        };
        let db = db.as_str()?;
        Some(Self {
            db: (!db.is_empty()).then(|| db.to_string()),
            from: from.as_str()?.to_string(),
            to: to.as_str()?.to_string(),
        })
    }
}

impl ShamirDb {
    /// Durable before the rename changes anything.
    pub(in crate::shamir_db::shamir_db::db) async fn begin_rename(
        &self,
        rename: &PendingRename,
    ) -> DbResult<()> {
        self.system_store
            .save_drop_list(PENDING_RENAMES, vec![rename.encode()])
            .await
    }

    pub(in crate::shamir_db::shamir_db::db) async fn end_rename(&self) -> DbResult<()> {
        self.system_store
            .save_drop_list(PENDING_RENAMES, Vec::new())
            .await
    }

    /// Finish the recorded rename, or undo it. Run at start, before anything
    /// is opened, and after a rename that failed, under the control lock.
    pub(in crate::shamir_db::shamir_db) async fn finish_renames(&self) -> DbResult<()> {
        let listed = self.system_store.load_drop_list(PENDING_RENAMES).await?;
        let Some(rename) = listed.first().and_then(PendingRename::decode) else {
            return Ok(());
        };
        let (from, to) = (rename.from.as_str(), rename.to.as_str());
        match rename.db.as_deref() {
            None => {
                // Without the new row nothing has moved.
                if self.system_store.load_database(to).await?.is_some() {
                    if self.has_db(from) {
                        // Reported as failed with the old name still live.
                        self.system_store.remove_database(to).await?;
                    } else {
                        self.move_database_rows(from, to).await?;
                    }
                }
            }
            Some(db) => {
                let new_row = self.system_store.load_repository_record(db, to).await?;
                if new_row.is_some() {
                    if self.get_db(db).is_some_and(|db| db.has_repo(from)) {
                        self.system_store.remove_repository(db, to).await?;
                    } else {
                        self.move_repository_rows(db, from, to).await?;
                    }
                }
            }
        }
        self.end_rename().await
    }

    /// Everything a database rename does to rows after the new database row
    /// and the in-memory move. Safe to run again.
    pub(in crate::shamir_db::shamir_db::db) async fn move_database_rows(
        &self,
        from: &str,
        to: &str,
    ) -> DbResult<()> {
        self.system_store.remove_database(from).await?;

        // Write-new-before-remove-old; `path` is preserved verbatim, so the
        // physical location is unchanged.
        for row in self.system_store.load_repositories().await? {
            if row.get("db_name").and_then(QueryValue::as_str) != Some(from) {
                continue;
            }
            let text = |field: &str| row.get(field).and_then(QueryValue::as_str);
            let repo_name = text("repo_name").unwrap_or_default();
            self.system_store
                .save_repository(
                    to,
                    repo_name,
                    text("engine").unwrap_or("in_memory"),
                    text("path"),
                    &ResourceMeta::from_record(&row),
                    durability_from_record(&row)?.as_ref(),
                )
                .await?;
            self.system_store.remove_repository(from, repo_name).await?;
        }

        // The whole record is re-keyed, so schema and validator fields survive.
        for row in self.system_store.load_tables().await? {
            if row.get("db_name").and_then(QueryValue::as_str) != Some(from) {
                continue;
            }
            let mut moved = row.clone();
            let QueryValue::Map(fields) = &mut moved else {
                log::warn!("rename of database '{from}': a table record is not a map");
                continue;
            };
            fields.insert("db_name".to_string(), QueryValue::Str(to.to_string()));
            let text = |field: &str| row.get(field).and_then(QueryValue::as_str);
            self.system_store.save_table_meta(&moved).await?;
            self.system_store
                .remove_table(
                    from,
                    text("repo_name").unwrap_or_default(),
                    text("table_name").unwrap_or_default(),
                )
                .await?;
        }

        // Validator bindings are `db/repo/table` strings: the live registry
        // first, then the durable records.
        self.validators().rename_database_bindings(from, to);
        self.rekey_validator_bound_in_catalogue(from, to).await
    }

    /// Everything a repository rename does to rows after the new repository
    /// row and the in-memory move. Safe to run again.
    pub(in crate::shamir_db::shamir_db::db) async fn move_repository_rows(
        &self,
        db_name: &str,
        from: &str,
        to: &str,
    ) -> DbResult<()> {
        self.system_store.remove_repository(db_name, from).await?;
        for row in self.system_store.load_tables().await? {
            if row.get("db_name").and_then(QueryValue::as_str) != Some(db_name)
                || row.get("repo_name").and_then(QueryValue::as_str) != Some(from)
            {
                continue;
            }
            let table_name = row
                .get("table_name")
                .and_then(QueryValue::as_str)
                .unwrap_or_default();
            let mut moved = row.clone();
            let QueryValue::Map(fields) = &mut moved else {
                return Err(DbError::Internal(format!(
                    "table catalogue row for '{db_name}/{from}/{table_name}' is not a map"
                )));
            };
            fields.insert("repo_name".to_string(), QueryValue::Str(to.to_string()));
            // Write-before-remove, so a crash leaves the new row resolvable.
            self.system_store.save_table_meta(&moved).await?;
            self.system_store
                .remove_table(db_name, from, table_name)
                .await?;
        }
        Ok(())
    }
}
