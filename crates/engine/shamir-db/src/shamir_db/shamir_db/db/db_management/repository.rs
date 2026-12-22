use std::path::PathBuf;

use shamir_query_types::durability::DurabilityOverride;

use crate::access::{Actor, ResourceMeta};
use crate::engine::db_instance::db_instance::DbInstance;
use crate::engine::repo::durability_policy::{effective_wal_segment_bytes, resolve};
use crate::engine::repo::RepoConfig;
use crate::shamir_db::repo_durability::durability_from_record;
use crate::shamir_db::shamir_db::{ReplicationControlGuard, ShamirDb};
use crate::types::value::QueryValue;
use crate::{DbError, DbResult};

impl ShamirDb {
    /// System-actor convenience wrapper around
    /// [`add_repo_as`](Self::add_repo_as).
    ///
    /// // SAFETY (wire-reachability, task #546): NEVER call this from a
    /// // wire-reachable path — it stamps the new repo's (and its inline
    /// // tables') owner as `Actor::System` unconditionally, silently
    /// // bypassing ACL attribution for whoever actually issued the
    /// // request. `handle_create_repo` (the real wire-reachable admin
    /// // handler) already calls `add_repo_as(db_name, config, real_actor)`
    /// // directly, never this bare wrapper. This function exists ONLY for
    /// // offline/CLI tooling and test setup that legitimately runs as the
    /// // system principal — grep every call site before adding a new one
    /// // from request-handling code.
    /// // `#[doc(hidden)]` (not `pub(crate)`): narrowing visibility would
    /// // break 50+ integration test files (a separate compiled crate) and
    /// // shamir-server's legitimate boot-time `add_repo` call in
    /// // `server_launcher.rs` — hiding from public rustdoc/API discovery
    /// // is the achievable P2 mitigation here (task #606).
    #[doc(hidden)]
    pub async fn add_repo(&self, db_name: &str, config: RepoConfig) -> DbResult<()> {
        self.add_repo_as_with_durability(db_name, config, Actor::System, None)
            .await
    }

    /// Like `add_repo` but stamps the repo (and its inline tables) with
    /// the given actor as owner.
    pub async fn add_repo_as(
        &self,
        db_name: &str,
        config: RepoConfig,
        actor: Actor,
    ) -> DbResult<()> {
        self.add_repo_as_with_durability(db_name, config, actor, None)
            .await
    }

    /// Like [`add_repo_as`](Self::add_repo_as) but resolves the sparse
    /// per-repo durability override against the server-default policy and
    /// opens the repo with the EFFECTIVE policy, then persists the override
    /// inside the catalogue record (S5c-X PR1b part 2).
    pub async fn add_repo_as_with_durability(
        &self,
        db_name: &str,
        config: RepoConfig,
        actor: Actor,
        durability: Option<&DurabilityOverride>,
    ) -> DbResult<()> {
        let repo_lock = self
            .repo_create_locks()
            .entry(db_name.to_string())
            .or_insert_with(|| std::sync::Arc::new(tokio::sync::Mutex::new(())))
            .clone();
        let _create_guard = repo_lock.lock().await;
        let _control = self.lock_replication_control().await;
        self.add_repo_as_with_durability_locked(db_name, config, actor, durability, &_control)
            .await
    }

    pub(crate) async fn add_repo_as_with_durability_locked(
        &self,
        db_name: &str,
        config: RepoConfig,
        actor: Actor,
        durability: Option<&DurabilityOverride>,
        _control: &ReplicationControlGuard<'_>,
    ) -> DbResult<()> {
        let db = self
            .get_db(db_name)
            .ok_or_else(|| DbError::NotFound(format!("Database '{}' not found", db_name)))?;

        let repo_name = config.name.clone();
        let storage_type = Self::extract_storage_type(&config.factory);
        let path = Self::extract_path(&config.factory);
        // Capture the inline table list before `config` is moved into
        // `db.add_repo`, so the per-repo table catalogue can be persisted
        // alongside the repo record (I.2).
        let mut config = config;
        for table in &mut config.tables {
            if table.store_id.is_none() {
                *table = table.clone().with_new_store_id();
            }
            table.validate_store_name()?;
        }
        let inline_tables = config
            .tables
            .iter()
            .map(|t| (t.name.clone(), t.enable_indexes, t.store_id))
            .collect::<Vec<_>>();

        // Opened privately, registered once its rows are durable.
        // A `Some` override is resolved against the server-default policy
        // HERE (not at next boot) so the running repo immediately runs the
        // effective policy; an invalid override fails before any mutation.
        let policy = resolve(
            &self.durability_policy,
            durability,
            effective_wal_segment_bytes(),
        )?;
        // A new repository takes a directory nothing else has used; if the
        // creation does not finish, the claim removes what it wrote.
        let dir = path.as_deref().map(PathBuf::from);
        let fresh = self
            .admit_repo_dir(db_name, &repo_name, db.has_repo(&repo_name), dir.as_deref())
            .await?;
        if fresh {
            self.forget_tables(db_name, Some(&repo_name)).await?;
        }
        let mut claim = match dir {
            Some(dir) if fresh => self.claim_repo_dir(dir).await?,
            _ => None,
        };
        let repo = match claim.as_mut() {
            Some(claim) => claim.open(config, policy).await?,
            None => DbInstance::build_repo(config, policy).await?,
        };

        let meta = ResourceMeta::owned_enforced(actor.clone());

        // Persist to system store
        if let Err(e) = self
            .system_store
            .save_repository(
                db_name,
                &repo_name,
                &storage_type,
                path.as_deref(),
                &meta,
                durability,
            )
            .await
        {
            // RV-DB-6540DC7B: any persist failure rolls back and propagates —
            // never report a CREATE that did not durably complete.
            db.remove_repo(&repo_name).await;
            if let Err(cleanup_error) = self
                .system_store
                .remove_repository(db_name, &repo_name)
                .await
            {
                log::warn!(
                    "shamir_db::add_repo: failed to roll back catalogue '{}/{}' after durability persist failure: {}",
                    db_name,
                    repo_name,
                    cleanup_error
                );
            }
            return Err(e);
        }

        // Persist the inline table catalogue so these tables are re-created
        // on the next open (I.2). Best-effort per table, matching the
        // repo-record persistence above.
        for (table_name, enable_indexes, store_id) in &inline_tables {
            if let Err(e) = self
                .system_store
                .save_table(
                    db_name,
                    &repo_name,
                    table_name,
                    *enable_indexes,
                    store_id.as_ref(),
                    &meta,
                )
                .await
            {
                // RV-DB-6540DC7B: failed inline catalogue persistence must not
                // return success with a live repo that won't reload correctly.
                db.remove_repo(&repo_name).await;
                for (persisted_name, _, _) in &inline_tables {
                    if let Err(cleanup_error) = self
                        .system_store
                        .remove_table(db_name, &repo_name, persisted_name)
                        .await
                    {
                        log::warn!(
                            "shamir_db::add_repo: failed to roll back table catalogue '{}/{}/{}': {}",
                            db_name,
                            repo_name,
                            persisted_name,
                            cleanup_error
                        );
                    }
                }
                if let Err(cleanup_error) = self
                    .system_store
                    .remove_repository(db_name, &repo_name)
                    .await
                {
                    log::warn!(
                        "shamir_db::add_repo: failed to roll back catalogue '{}/{}': {}",
                        db_name,
                        repo_name,
                        cleanup_error
                    );
                }
                return Err(e);
            }
        }

        db.install_repo(repo);
        if let Some(claim) = claim {
            claim.keep().await;
        }

        Ok(())
    }

    pub async fn remove_repo(&self, db_name: &str, repo_name: &str) -> DbResult<bool> {
        let repo_lock = self
            .repo_create_locks()
            .entry(db_name.to_string())
            .or_insert_with(|| std::sync::Arc::new(tokio::sync::Mutex::new(())))
            .clone();
        let _create_guard = repo_lock.lock().await;
        let _control = self.lock_replication_control().await;
        self.remove_repo_locked(db_name, repo_name, &_control).await
    }

    /// Lock-free variant of [`Self::remove_repo`].
    ///
    /// The `_control` guard parameter ENFORCES that the caller holds the
    /// replication control lock (non-reentrant — never acquired here).
    pub(crate) async fn remove_repo_locked(
        &self,
        db_name: &str,
        repo_name: &str,
        _control: &ReplicationControlGuard<'_>,
    ) -> DbResult<bool> {
        // S5c-X PR8b-2: refuse DROP of a referenced destination BEFORE any
        // live or durable mutation.
        self.ensure_destinations_unbound(db_name, Some(repo_name), "DROP")
            .await?;
        if let Some(db) = self.get_db(db_name) {
            if !db.has_repo(repo_name) {
                return Ok(false);
            }
            let dir = self.catalogued_repo_dir(db_name, repo_name).await?;
            // Held to the end: removal is scheduled once the row is gone.
            let repos = [(repo_name.to_string(), dir)];
            let _release = self.release_repo_dirs(db_name, &repos).await?;
            let rows = [(db_name.to_string(), repo_name.to_string())];
            self.reclaimer.note_dropped_rows(&rows).await?;
            // Unregistered first, then the repository row, then its tables' rows.
            let removed = db.remove_repo(repo_name).await;
            if removed {
                // RV-DB-6540DC7B: a failed catalogue removal must surface —
                // returning Ok(true) would claim a drop that did not complete.
                self.system_store
                    .remove_repository(db_name, repo_name)
                    .await?;
                self.forget_tables(db_name, Some(repo_name)).await?;
                self.forget_repo_records(&repos).await;
                self.reclaimer.forget_dropped_rows(&rows).await;
            }
            Ok(removed)
        } else {
            Ok(false)
        }
    }

    /// Rename a repository, preserving its tables, data, indexes, and
    /// catalogue metadata (Phase F.3 — RENAME REPO).
    ///
    /// Contract:
    /// - **Logical re-key only** — the in-memory `RepoInstance` is moved
    ///   to the new key in `DbInstance::repos` and its `name` field is
    ///   updated. The repo's physical table stores
    ///   (`__data__<table>` / `__info__<table>` / `__history__<table>`)
    ///   are keyed only by table name *inside* the repo, so they travel
    ///   with the repo under the new logical key at zero cost. No
    ///   `rename_table_stores` is invoked and no drain is needed.
    /// - **Catalogue re-key** — the old `(db, from)` repositories row is
    ///   removed and a new `(db, to)` row is written preserving
    ///   `engine` / `path` / `ResourceMeta`. Every child table's catalogue
    ///   row `(db, from, table)` is likewise re-keyed to `(db, to, table)`.
    ///
    /// Guards (refuse with a typed [`DbError`] instead of leaving
    /// dangling state):
    /// - The source repo must exist; the destination must not.
    pub async fn rename_repo_as(
        &self,
        db_name: &str,
        from: &str,
        to: &str,
        _actor: Actor,
    ) -> DbResult<()> {
        let repo_lock = self
            .repo_create_locks()
            .entry(db_name.to_string())
            .or_insert_with(|| std::sync::Arc::new(tokio::sync::Mutex::new(())))
            .clone();
        let _create_guard = repo_lock.lock().await;
        let _control = self.lock_replication_control().await;
        let _change = self.hold_off_backup(&format!("rename of repository '{from}'"))?;
        // S5c-X PR8b-2: refuse RENAME of a destination referenced by a
        // durable subscription binding BEFORE any live or durable mutation.
        self.ensure_destinations_unbound(db_name, Some(from), "RENAME")
            .await?;
        let db = self
            .get_db(db_name)
            .ok_or_else(|| DbError::NotFound(format!("Database '{}' not found", db_name)))?;

        // Existence guards.
        if !db.has_repo(from) {
            return Err(DbError::NotFound(format!(
                "Repository '{}/{}' not found",
                db_name, from
            )));
        }
        if db.has_repo(to) {
            return Err(DbError::Validation(format!(
                "cannot rename repo '{}/{}' to '{}': destination repository already exists",
                db_name, from, to
            )));
        }

        if db
            .get_repo(from)
            .is_some_and(|repo| repo.has_rename_in_doubt())
        {
            return Err(DbError::Conflict(format!(
                "rename in doubt: repository '{db_name}/{from}' contains an unresolved table rename"
            )));
        }

        // Snapshot the table list BEFORE the re-key so the catalogue rows
        // can be rewritten once the in-memory re-key has succeeded.
        let table_names = db.list_tables(from).unwrap_or_default();

        // Load the persisted repo record to preserve engine/path/meta
        // across the re-key.
        let old_repo_record = self
            .system_store
            .load_repository_record(db_name, from)
            .await?
            .ok_or_else(|| {
                DbError::NotFound(format!(
                    "repository catalogue record for '{}/{}' not found",
                    db_name, from
                ))
            })?;

        let engine = old_repo_record
            .get("engine")
            .and_then(|v| v.as_str())
            .unwrap_or("in_memory")
            .to_string();
        let path = old_repo_record
            .get("path")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        let existing_meta = ResourceMeta::from_record(&old_repo_record);
        let existing_durability = durability_from_record(&old_repo_record)?;

        // 1. Persist the new repo catalogue row before `to` is live: a live
        //    name without a row is closed, and a failed save changes nothing.
        //    Write-new-before-remove-old stays (RV-DB-6540DC7B), so a crash
        //    in between leaves the new repo resolvable on reboot.
        self.system_store
            .save_repository(
                db_name,
                to,
                &engine,
                path.as_deref(),
                &existing_meta,
                existing_durability.as_ref(),
            )
            .await?;
        // 2. In-memory re-key (no per-table store copy).
        let renamed = db.rename_repo(from, to);
        debug_assert!(renamed, "rename_repo returned false despite has_repo guard");
        self.system_store.remove_repository(db_name, from).await?;

        // 3. Re-key every child table's catalogue row: load the old row,
        //    write a new one under `(db, to, table)` preserving meta +
        //    enable_indexes, then remove the old `(db, from, table)` row.
        //    Write-before-remove so a crash leaves the new row resolvable.
        for table_name in &table_names {
            match self
                .system_store
                .load_table_record(db_name, from, table_name)
                .await
            {
                Ok(Some(rec)) => {
                    let mut new_rec = rec.clone();
                    if let QueryValue::Map(fields) = &mut new_rec {
                        fields.insert("db_name".to_string(), QueryValue::Str(db_name.to_string()));
                        fields.insert("repo_name".to_string(), QueryValue::Str(to.to_string()));
                    } else {
                        return Err(DbError::Internal(format!(
                            "table catalogue row for '{}/{}/{}' is not a map",
                            db_name, from, table_name
                        )));
                    }
                    // Re-key the complete row so schema and validator fields survive.
                    self.system_store.save_table_meta(&new_rec).await?;
                    self.system_store
                        .remove_table(db_name, from, table_name)
                        .await?;
                }
                Ok(None) => {
                    log::warn!(
                        "shamir_db::rename_repo: no catalogue row for '{}/{}/{}' \
                         (continuing)",
                        db_name,
                        from,
                        table_name
                    );
                }
                Err(e) => return Err(e),
            }
        }

        Ok(())
    }
}
