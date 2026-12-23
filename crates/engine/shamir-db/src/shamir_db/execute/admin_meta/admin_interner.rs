//! Admin handlers: InternerDump, InternerTouch (Stage 5d).
//!
//! Both ops target the per-repo interner that lives on `RepoInstance`.
//! They are transport-only: the server resolves ids / names; building a
//! client-side auto-cache is deferred to Stage 5.

use crate::access::{Action, ResourcePath};
use crate::engine::repo::RepoInstance;
use crate::query::batch::{BatchError, BatchOp};
use crate::query::read::QueryResult;
use crate::{DbError, DbResult};
use shamir_query_types::admin::types::{
    DictionaryDumpReceipt, DictionaryReceipt, DictionaryTouchReceipt,
};
use shamir_query_types::read::receipts::TypedReplyDto;
use shamir_tx::MvccStore;
use shamir_types::core::interner::quota::{
    MAX_REGISTRATION_NAMES_PER_REQUEST, MAX_REGISTRATION_NAME_BYTES, MAX_REPO_REGISTRATION_BYTES,
    MAX_REPO_REGISTRATION_NAMES,
};
use shamir_types::core::interner::Interner;
use std::sync::Arc;

const MAX_REGISTRATION_BYTES_PER_REQUEST: usize = 60 * 1024;
/// Names the server attaches to history rows once they are registered.
const HISTORY_NAMES: [&str; 2] = ["_version", "_ts"];

use super::admin_dispatch::ShamirAdminExecutor;
use super::helpers::admin_typed_result;

/// The version stores of `tables`: each keeps the field ids of its records.
async fn version_stores(repo: &RepoInstance, tables: &[String]) -> DbResult<Vec<Arc<MvccStore>>> {
    let mut stores = Vec::with_capacity(tables.len());
    for name in tables {
        let table = match repo.get_table(name).await {
            Ok(table) => table,
            Err(DbError::NotFound(_)) => continue,
            Err(error) => return Err(error),
        };
        let store = table
            .mvcc_store()
            .ok_or_else(|| DbError::Internal(format!("table '{name}' has no version store")))?;
        stores.push(store);
    }
    Ok(stores)
}

impl ShamirAdminExecutor {
    /// The tables of `repo` on which the caller may take `action`.
    async fn tables_allowing(
        &self,
        repo: &RepoInstance,
        repo_name: &str,
        action: Action,
    ) -> Vec<String> {
        let mut allowed = Vec::new();
        for table in repo.list_table_names() {
            let path = ResourcePath::table(self.db_name.clone(), repo_name, table.as_str());
            if self
                .shamir
                .authorize_access(&self.actor, &path, action)
                .await
                .is_ok()
            {
                allowed.push(table);
            }
        }
        allowed
    }

    /// Dump the repo interner dictionary (id → name).
    ///
    /// Read-style admin op. `Action::Read` on the repo Store resource gives
    /// the whole dictionary. A caller without it but with `Read` or `Write` on
    /// a table of the repo gets only the names held by the records of the
    /// tables it may read, with the watermark left at `since`: the reply
    /// claims no completeness.
    ///
    /// Without `since` every such entry is returned; with `since` only entries
    /// with id > `since` are (delta refresh).
    ///
    /// The reported `watermark` is the highest gap-free id present in the
    /// returned snapshot — the `entries_after` high-water mark, or for a
    /// full dump the max id among `all_entries()`. This is deliberately
    /// NOT `interner.len()`: under concurrent `touch_ind` the forward
    /// map's `len()` can outrun the reverse vec by a window, so using
    /// `len()` would advertise an id whose name was not actually returned.
    pub(super) async fn handle_interner_dump(
        &self,
        batch_op: &BatchOp,
    ) -> Result<QueryResult, BatchError> {
        let BatchOp::InternerDump(op) = batch_op else {
            unreachable!("handle_interner_dump called with non-InternerDump op");
        };

        let err = |msg: String| BatchError::QueryError {
            alias: String::new(),
            message: msg,
            code: None,
        };
        let err_code = |code: &str, msg: String| BatchError::QueryError {
            alias: String::new(),
            message: msg,
            code: Some(code.to_string()),
        };
        let err_access =
            |e: shamir_types::access::AccessError| err_code("access_denied", e.to_string());

        let repo_read = self
            .shamir
            .authorize_access(
                &self.actor,
                &ResourcePath::store(self.db_name.clone(), op.interner_dump.clone()),
                Action::Read,
            )
            .await;
        let repo = self
            .shamir
            .get_db(&self.db_name)
            .and_then(|db| self.pinned.resolve(&db, &op.interner_dump));
        // `Some` limits the reply to the names of these tables.
        let own_tables = match repo_read {
            Ok(()) => None,
            Err(denial) => {
                let Some(repo) = repo.as_ref() else {
                    return Err(err_access(denial));
                };
                let readable = self
                    .tables_allowing(repo, &op.interner_dump, Action::Read)
                    .await;
                if readable.is_empty()
                    && self
                        .tables_allowing(repo, &op.interner_dump, Action::Write)
                        .await
                        .is_empty()
                {
                    return Err(err_access(denial));
                }
                Some(readable)
            }
        };
        let repo = repo.ok_or_else(|| {
            err(format!(
                "Repository '{}.{}' not found",
                self.db_name, op.interner_dump
            ))
        })?;
        let own_stores = match &own_tables {
            Some(tables) => version_stores(&repo, tables)
                .await
                .map_err(|e| err(e.to_string()))?,
            None => Vec::new(),
        };
        let mut own_ids = Vec::with_capacity(own_stores.len());
        for store in &own_stores {
            own_ids.push(store.field_ids().await.map_err(|e| err(e.to_string()))?);
        }
        let permit = repo
            .write_domain()
            .admit()
            .await
            .map_err(|e| err(e.to_string()))?;
        let fence = repo
            .dictionary_incarnation_admitted(&permit)
            .await
            .map_err(|e| err(e.to_string()))?;
        let mgr = repo.repo_interner().await.map_err(|e| err(e.to_string()))?;
        let interner = mgr.get().await.map_err(|e| err(e.to_string()))?;

        let since = op.since.unwrap_or(0);
        let mut snapshot = interner.dictionary_snapshot(since).map_err(|_| {
            err_code(
                "invalid_request",
                "interner cursor is ahead of the contiguous dictionary".to_string(),
            )
        })?;
        if let Some(tables) = &own_tables {
            let history: Vec<u64> = HISTORY_NAMES
                .iter()
                .filter(|_| !tables.is_empty())
                .filter_map(|name| interner.get_ind(name))
                .map(|key| key.id())
                .collect();
            snapshot.entries.retain(|(key, _)| {
                let id = key.id();
                history.contains(&id) || own_ids.iter().any(|ids| ids.contains(id))
            });
            snapshot.watermark = since;
        }
        Ok(admin_typed_result(TypedReplyDto::DictionaryReceipt(
            DictionaryReceipt::Dump(DictionaryDumpReceipt {
                incarnation: fence.incarnation,
                watermark: snapshot.watermark,
                entries: snapshot
                    .entries
                    .into_iter()
                    .map(|(key, name)| (key.id(), name.as_str().to_owned()))
                    .collect(),
            }),
        )))?
    }

    /// Register field NAMES, returning the assigned ids in request order.
    ///
    /// Write-style admin op: authorizes `Action::Write` on the repo Store
    /// resource, or on one of the repo's tables: writing that table needs the
    /// ids of its new field names.
    /// Newly-minted ids are persisted (`mgr.persist()`) so they survive a
    /// crash. §9.4: a key is ALWAYS a name; `"42"` interns to whatever id
    /// the interner assigns, never raw id 42.
    pub(super) async fn handle_interner_touch(
        &self,
        batch_op: &BatchOp,
    ) -> Result<QueryResult, BatchError> {
        let BatchOp::InternerTouch(op) = batch_op else {
            unreachable!("handle_interner_touch called with non-InternerTouch op");
        };

        let err = |msg: String| BatchError::QueryError {
            alias: String::new(),
            message: msg,
            code: None,
        };
        let err_code = |code: &str, msg: String| BatchError::QueryError {
            alias: String::new(),
            message: msg,
            code: Some(code.to_string()),
        };
        let err_access =
            |e: shamir_types::access::AccessError| err_code("access_denied", e.to_string());

        if let Err(denial) = self
            .shamir
            .authorize_access(
                &self.actor,
                &ResourcePath::store(self.db_name.clone(), op.interner_touch.clone()),
                Action::Write,
            )
            .await
        {
            let repo = self
                .shamir
                .get_db(&self.db_name)
                .and_then(|db| self.pinned.resolve(&db, &op.interner_touch));
            let writes_a_table = match repo {
                Some(repo) => !self
                    .tables_allowing(&repo, &op.interner_touch, Action::Write)
                    .await
                    .is_empty(),
                None => false,
            };
            if !writes_a_table {
                return Err(err_access(denial));
            }
        }

        let registration_bytes = op
            .names
            .iter()
            .try_fold(0usize, |total, name| total.checked_add(name.len()));
        if op.names.len() > MAX_REGISTRATION_NAMES_PER_REQUEST
            || registration_bytes.is_none_or(|bytes| bytes > MAX_REGISTRATION_BYTES_PER_REQUEST)
            || op.names.iter().any(|name| {
                name.len() > MAX_REGISTRATION_NAME_BYTES
                    || Interner::validate_registration_name(name).is_err()
            })
        {
            return Err(err_code(
                "invalid_request",
                "interner registration rejected".to_string(),
            ));
        }

        let repo = self
            .shamir
            .get_db(&self.db_name)
            .and_then(|db| self.pinned.resolve(&db, &op.interner_touch))
            .ok_or_else(|| {
                err(format!(
                    "Repository '{}.{}' not found",
                    self.db_name, op.interner_touch
                ))
            })?;
        let permit = repo
            .write_domain()
            .admit()
            .await
            .map_err(|e| err(e.to_string()))?;
        let fence = repo
            .dictionary_incarnation_admitted(&permit)
            .await
            .map_err(|e| err(e.to_string()))?;
        let mgr = repo.repo_interner().await.map_err(|e| err(e.to_string()))?;
        let interner = mgr.get().await.map_err(|e| err(e.to_string()))?;

        // Intern each name idempotently; touch_ind returns New | Exists,
        // both carry the assigned InternerKey. A name already present
        // returns its existing id (idempotent re-touch). On quota failure
        // (acceptance 7) the prefix already interned in THIS request is
        // persisted, and the failed name yields no mapping.
        let mut mappings: Vec<(String, u64)> = Vec::with_capacity(op.names.len());
        for name in &op.names {
            let usage = interner.quota_usage();
            let is_new = interner.get_ind(name).is_none();
            let bytes = u64::try_from(name.len()).unwrap_or(u64::MAX);
            if is_new
                && (usage.0 >= MAX_REPO_REGISTRATION_NAMES
                    || usage.1.saturating_add(bytes) > MAX_REPO_REGISTRATION_BYTES)
            {
                mgr.persist().await.map_err(|pe| err(pe.to_string()))?;
                return Err(err_code(
                    "interner_quota_exceeded",
                    "interner registration rejected".to_string(),
                ));
            }
            match interner.touch_ind(name) {
                Ok(touch) => {
                    let id = touch.into_key().id();
                    interner.require_issued_id(id).map_err(|_| {
                        err_code(
                            "interner_id_not_issued",
                            "interner registration rejected".to_string(),
                        )
                    })?;
                    mappings.push((name.clone(), id));
                }
                Err(_) => {
                    mgr.persist().await.map_err(|pe| err(pe.to_string()))?;
                    return Err(err_code(
                        "interner_quota_exceeded",
                        "interner registration rejected".to_string(),
                    ));
                }
            }
        }

        // Durability: newly-minted ids must survive a crash. persist()
        // writes the delta since the last chunk as an append-only chunk.
        mgr.persist().await.map_err(|e| err(e.to_string()))?;

        let epoch = interner.max_published_id();

        Ok(admin_typed_result(TypedReplyDto::DictionaryReceipt(
            DictionaryReceipt::Touch(DictionaryTouchReceipt {
                incarnation: fence.incarnation,
                observed_high: epoch,
                ids: mappings.into_iter().map(|(_, id)| id).collect(),
            }),
        )))?
    }
}
