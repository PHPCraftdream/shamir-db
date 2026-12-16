//! Admin handlers: CreateTable, DropTable, CreateIndex, DropIndex.

use crate::access::{Action, ResourcePath};
use crate::query::batch::{BatchError, BatchOp};
use crate::query::read::{DdlOpKind, DdlOpState, DdlOpStatus, QueryResult};
use crate::types::value::QueryValue;
use shamir_types::mpack;

use super::admin_dispatch::ShamirAdminExecutor;
use super::helpers::{admin_result, admin_result_with_op_id, apply_table_retention};

use log::error;

impl ShamirAdminExecutor {
    pub(super) async fn handle_create_table(
        &self,
        op: &crate::query::admin::CreateTableOp,
    ) -> Result<QueryResult, BatchError> {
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

        // Auth runs BEFORE the if_not_exists existence probe (#995): an
        // unauthorized caller must not be able to learn whether a table they
        // have no Create right on already exists, by toggling if_not_exists
        // (or relying on the duplicate-error path) and observing the
        // distinguishable outcomes (silent {"existed": true} no-op / "exists"
        // error vs access_denied). This is a pre-auth existence oracle
        // otherwise. Mirrors #989's fix for handle_drop_index/handle_rename_index.
        self.shamir
            .authorize_access(
                &self.actor,
                &ResourcePath::store(self.db_name.clone(), op.repo.clone()),
                Action::Create,
            )
            .await
            .map_err(err_access)?;

        let _control = self.shamir.lock_replication_control().await;
        if let Some(repo) = self
            .shamir
            .get_db(&self.db_name)
            .and_then(|db| db.get_repo(&op.repo))
        {
            repo.check_table_rename_fence(&op.create_table)
                .map_err(|e| BatchError::QueryError {
                    alias: String::new(),
                    message: e.to_string(),
                    code: e.code().map(str::to_owned),
                })?;
        }
        // Check existence for if_not_exists / duplicate guard.
        if let Some(db) = self.shamir.get_db(&self.db_name) {
            if db.has_table(&op.repo, &op.create_table) {
                if op.if_not_exists {
                    return Ok(admin_result(mpack!({
                        "created_table": @(QueryValue::Str(op.create_table.clone())),
                        "repo": @(QueryValue::Str(op.repo.clone())),
                        "created": false,
                        "existed": true,
                    })));
                }
                return Err(err_code(
                    "exists",
                    format!(
                        "Table '{}' already exists in repository '{}'",
                        op.create_table, op.repo
                    ),
                ));
            }
        }
        // Route through ShamirDb so the table is persisted to the
        // catalogue and survives a restart (I.2).
        self.shamir
            .add_table_as_locked(
                &self.db_name,
                &op.repo,
                &op.create_table,
                false,
                self.actor.clone(),
                &_control,
            )
            .await
            .map_err(|e| err(e.to_string()))?;

        // T3: apply per-table history retention at creation time.
        if let Some(ref dto) = op.retention {
            dto.validate().map_err(err)?;
            apply_table_retention(
                &self.shamir,
                &self.db_name,
                &op.repo,
                &op.create_table,
                crate::engine::repo::to_mvcc_retention(dto),
            )
            .await?;
        }

        Ok(admin_result(mpack!({
            "created_table": @(QueryValue::Str(op.create_table.clone())),
            "repo": @(QueryValue::Str(op.repo.clone())),
            "created": true,
            "existed": false,
        })))
    }

    pub(super) async fn handle_drop_table(
        &self,
        op: &crate::query::admin::DropTableOp,
    ) -> Result<QueryResult, BatchError> {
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

        // Auth runs BEFORE the if_exists existence probe (#995): an
        // unauthorized caller must not be able to learn whether a table they
        // have no Delete right on exists, by toggling if_exists and observing
        // the distinguishable outcomes (silent {"existed": false} no-op vs
        // access_denied). This is a pre-auth existence oracle otherwise.
        // Mirrors #989's fix for handle_drop_index/handle_rename_index.
        self.shamir
            .authorize_access(
                &self.actor,
                &ResourcePath::table(self.db_name.clone(), op.repo.clone(), op.drop_table.clone()),
                Action::Delete,
            )
            .await
            .map_err(err_access)?;

        let _control = self.shamir.lock_replication_control().await;
        if let Some(repo) = self
            .shamir
            .get_db(&self.db_name)
            .and_then(|db| db.get_repo(&op.repo))
        {
            repo.check_table_rename_fence(&op.drop_table)
                .map_err(|e| BatchError::QueryError {
                    alias: String::new(),
                    message: e.to_string(),
                    code: e.code().map(str::to_owned),
                })?;
        }
        // if_exists early-exit: missing db or missing table → no-op.
        if op.if_exists {
            let exists = self
                .shamir
                .get_db(&self.db_name)
                .is_some_and(|db| db.has_table(&op.repo, &op.drop_table));
            if !exists {
                return Ok(admin_result(mpack!({
                    "dropped_table": @(QueryValue::Str(op.drop_table.clone())),
                    "existed": false,
                })));
            }
        }

        // Phase D.3 — reverse-FK drop guard.
        //
        // Refuse to drop a table that is still referenced by another table's
        // foreign key (any action — Restrict, Cascade, SetNull, NoAction).
        // Dropping a referenced parent would orphan the child FK and leave
        // dangling references.
        //
        // Discovery reads the PERSISTED catalogue schema from the system-store
        // (not the in-memory `TableManager` binding cache). The admin path's
        // `DbInstance` and the engine execute-path instance keep independent
        // in-memory buffers, so a validator binding just written through the
        // execute-path compile step is not reliably visible on the admin
        // handle. The catalogue is the coherent source of truth — every
        // `set_table_schema` commits the FK there before this guard runs.
        let Some(db) = self.shamir.get_db(&self.db_name) else {
            return Err(err(format!("Database '{}' not found", self.db_name)));
        };
        self.shamir
            .reject_drop_if_fk_reference(&self.db_name, &op.repo, &op.drop_table)
            .await
            .map_err(|e| match e {
                crate::DbError::Validation(message) => err_code("drop_refused_fk", message),
                other => err(other.to_string()),
            })?;
        if op.cascade {
            if let Ok(table) = db.get_table(&op.repo, &op.drop_table).await {
                // F-3 (#1030): hold `ddl_admission` (via `begin_write_barrier`)
                // for this WHOLE block of direct index-registry mutations.
                // Pre-fix, these manager-level primitives
                // (`index_manager_ref().drop_index`/`drop_unique_index`,
                // `sorted_indexes().drop_index`, `index2_registry().remove_by_id`)
                // bypassed the barrier `TableManager`'s own
                // `drop_index`/`drop_unique_index`/`drop_sorted_index`/
                // `drop_index2` wrappers take — violating the precondition
                // `IndexRegistry::insert`'s doc comment states every
                // registry-mutating DDL op must uphold (see
                // `crates/index/shamir-index/src/registry.rs`, "# Precondition"):
                // a concurrent `CREATE INDEX` could race this cascade's
                // direct drops to the same next generation-counter value,
                // un-serialized. One `begin_write_barrier` acquisition
                // covering the entire block (not four separate ones, which
                // would only serialize against itself) restores that
                // guarantee. Bit choice: `REGULAR_INDEX_CREATE` — the same
                // single `ddl_admission` mutex backs every bit
                // (`begin_write_barrier`'s Step 0), so any one existing bit
                // is sufficient for the admission serialization this fix
                // needs; no new bit is minted since the table is about to
                // be removed entirely regardless of which writers see the
                // slow path via this specific bit. The raw manager
                // primitives the sweep uses do NOT themselves acquire
                // `ddl_admission`/`unique_write_lock` (confirmed by reading
                // `TableManager::drop_index`/`drop_unique_index`/
                // `drop_sorted_index`/`drop_index2`, which call these exact
                // primitives AFTER already taking the barrier) — so
                // acquiring it once cannot re-enter the non-reentrant
                // `tokio::sync::Mutex`.
                //
                // S5c-X: the sweep itself is engine-owned now — the facade
                // acquires repo admission and
                // `TableManager::drop_all_indexes_for_table_removal_admitted`
                // runs the identical barrier + raw primitive sequence
                // internally (write_receipt/admission/admitted_ops.rs).
                let repo_instance = db
                    .get_repo(&op.repo)
                    .ok_or_else(|| err(format!("Repository '{}' not found", op.repo)))?;
                let permit = repo_instance
                    .write_domain()
                    .admit()
                    .await
                    .map_err(|e| err(e.to_string()))?;
                table
                    .drop_all_indexes_for_table_removal_admitted(&permit)
                    .await
                    .map_err(|e| err(e.to_string()))?;
                // Release repo admission before the rest of the DROP TABLE
                // flow (non-reentrant repository write mutex).
                drop(permit);
            }
        }

        let removed = self
            .shamir
            .drop_table_cleaning_validators_locked(
                &self.db_name,
                &op.repo,
                &op.drop_table,
                &_control,
            )
            .await
            .map_err(|e| err(e.to_string()))?;
        Ok(admin_result(mpack!({
            "dropped_table": @(QueryValue::Str(op.drop_table.clone())),
            "existed": @(QueryValue::Bool(removed)),
        })))
    }

    pub(super) async fn handle_rename_table(
        &self,
        batch_op: &BatchOp,
    ) -> Result<QueryResult, BatchError> {
        let BatchOp::RenameTable(op) = batch_op else {
            unreachable!("handle_rename_table called with non-RenameTable op");
        };

        let err_code = |code: &str, msg: String| BatchError::QueryError {
            alias: String::new(),
            message: msg,
            code: Some(code.to_string()),
        };
        let err_access =
            |e: shamir_types::access::AccessError| err_code("access_denied", e.to_string());

        // Auth: Write on the source table (rename mutates the table's
        // identity). Mirrors the function/validator rename auth path.
        self.shamir
            .authorize_access(
                &self.actor,
                &ResourcePath::table(
                    self.db_name.clone(),
                    op.repo.clone(),
                    op.rename_table.clone(),
                ),
                Action::Write,
            )
            .await
            .map_err(err_access)?;

        let _control = self.shamir.lock_replication_control().await;
        self.shamir
            .rename_table_as_locked(
                &self.db_name,
                &op.repo,
                &op.rename_table,
                &op.to,
                self.actor.clone(),
                &_control,
            )
            .await
            .map_err(|e| BatchError::QueryError {
                alias: String::new(),
                message: e.to_string(),
                code: e.code().map(str::to_owned),
            })?;
        Ok(admin_result(mpack!({
            "renamed_table": @(QueryValue::Str(op.rename_table.clone())),
            "to": @(QueryValue::Str(op.to.clone())),
            "repo": @(QueryValue::Str(op.repo.clone())),
        })))
    }

    pub(super) async fn handle_create_index(
        &self,
        op: &crate::query::admin::CreateIndexOp,
    ) -> Result<QueryResult, BatchError> {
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

        self.shamir
            .authorize_access(
                &self.actor,
                &ResourcePath::table(self.db_name.clone(), op.repo.clone(), op.table.clone()),
                Action::Write,
            )
            .await
            .map_err(err_access)?;
        let db = self
            .shamir
            .get_db(&self.db_name)
            .ok_or_else(|| err(format!("Database '{}' not found", self.db_name)))?;
        let table = db
            .get_table(&op.repo, &op.table)
            .await
            .map_err(|e| err(e.to_string()))?;
        // Inject the per-DB scalar resolver so create_index_v2 can validate
        // user-registered trusted_pure scalars for functional indexes.
        table
            .set_scalar_resolver(shamir_funclib::scalar_resolver::ScalarResolver::new(
                std::sync::Arc::clone(db.scalars()),
            ))
            .await;

        // Check if the index already exists (for if_not_exists / dup guard).
        //
        // Checked across ALL FOUR index families (regular, unique, sorted,
        // index2) via the shared cross-family helper — not just the
        // base_index family `op.unique` selects. Before F-4 (#1029) this
        // probed only `unique_index_exists`/`index_exists`, so sorted/fts/
        // vector/functional CREATE never observed an existing SAME-family
        // duplicate here; control fell through into
        // `create_sorted_index_with_include`/`create_index_v2`, where R0-C's
        // own cross-family preflight (`any_index_exists`) unconditionally
        // errors regardless of `if_not_exists`. Using the same helper here
        // makes `IF NOT EXISTS` a correct no-op for every family.
        let already_exists = table.any_index_exists(&op.create_index).await;
        if already_exists {
            if op.if_not_exists {
                return Ok(admin_result(mpack!({
                    "created_index": @(QueryValue::Str(op.create_index.clone())),
                    "table": @(QueryValue::Str(op.table.clone())),
                    "created": false,
                    "existed": true,
                })));
            }
            return Err(err_code(
                "exists",
                format!(
                    "Index '{}' already exists on table '{}'",
                    op.create_index, op.table
                ),
            ));
        }

        // IdPath segments are published field ids — reverse-resolve each
        // through the table's dictionary (a nameless id is corruption).
        let view = table.info_store_read_view();
        let mut field_names: Vec<Vec<String>> = Vec::with_capacity(op.fields.len());
        for path in &op.fields {
            let mut names = Vec::with_capacity(path.segments().len());
            for seg in path.segments() {
                let name = view
                    .interner_str(seg.get())
                    .await
                    .map_err(|e| err(e.to_string()))?
                    .ok_or_else(|| {
                        err(format!("field id {} has no dictionary spelling", seg.get()))
                    })?;
                names.push(name);
            }
            field_names.push(names);
        }
        // For single-segment paths, join as dot-separated for create_index API
        let paths: Vec<String> = field_names
            .iter()
            .map(|segments| segments.join("."))
            .collect();
        let path_refs: Vec<&str> = paths.iter().map(|s| s.as_str()).collect();
        let include_names: Vec<Vec<String>> = {
            let mut out = Vec::with_capacity(op.include.len());
            for path in &op.include {
                let mut names = Vec::with_capacity(path.segments().len());
                for seg in path.segments() {
                    let name = view
                        .interner_str(seg.get())
                        .await
                        .map_err(|e| err(e.to_string()))?
                        .ok_or_else(|| {
                            err(format!("field id {} has no dictionary spelling", seg.get()))
                        })?;
                    names.push(name);
                }
                out.push(names);
            }
            out
        };

        // P1-6 (#970): cross-type validation that runs for EVERY index_type.
        // The original 3 checks below (sorted&&unique, include&&!sorted,
        // sorted+multi-field) only run in the btree branch — i.e. AFTER the
        // non-btree early return below — so a non-btree index_type silently
        // ignored `.unique()`, `.sorted()`, and cross-family options (e.g.
        // `.unique().index_type("vector")` silently created a non-unique
        // vector index). These new checks close that gap.
        //
        // The exact wording is mirrored in
        // `CreateIndexBuildError::Display` (Rust try_build) and the TS
        // `createIndex()` builder so a caller sees the same explanation
        // everywhere.
        let itype = op.index_type.as_deref();
        let non_btree = matches!(itype, Some("vector") | Some("fts") | Some("functional"));

        // 1. At least one field for ANY index type.
        if op.fields.is_empty() {
            return Err(err("CREATE INDEX requires at least one field".to_string()));
        }
        // 2. `unique` is only meaningful for btree/hash indexes.
        if op.unique && non_btree {
            return Err(err(format!(
                "`unique` is not supported for '{}' indexes; only btree/hash indexes can be unique",
                itype.unwrap()
            )));
        }
        // 3. `sorted` is only meaningful for btree indexes.
        if op.sorted && non_btree {
            return Err(err(format!(
                "`sorted` is not supported for '{}' indexes",
                itype.unwrap()
            )));
        }
        // 4. Vector index requires a positive dimension.
        if itype == Some("vector") && (op.vector_dim.is_none() || op.vector_dim == Some(0)) {
            return Err(err("vector index requires `vector_dim` > 0".to_string()));
        }
        // 5. Vector metric must be a recognized value.
        if itype == Some("vector") {
            if let Some(m) = op.vector_metric.as_deref() {
                if !matches!(m, "l2" | "dot" | "cosine") {
                    return Err(err(format!(
                        "unknown vector_metric '{}'; expected 'l2', 'dot', or 'cosine'",
                        m
                    )));
                }
            }
        }
        // 6. Vector-specific options are only valid for vector indexes.
        if itype != Some("vector")
            && (op.vector_dim.is_some()
                || op.vector_metric.is_some()
                || op.vector_quantization.is_some())
        {
            return Err(err(
                "vector_dim/vector_metric/vector_quantization are only valid for 'vector' indexes"
                    .to_string(),
            ));
        }
        // 7. FTS-specific options are only valid for FTS indexes.
        if itype != Some("fts") && (op.fts_tokenizer.is_some() || op.fts_language.is_some()) {
            return Err(err(
                "fts_tokenizer/fts_language are only valid for 'fts' indexes".to_string(),
            ));
        }
        // 8. Functional-specific options are only valid for functional indexes.
        if itype != Some("functional")
            && (op.functional_op.is_some() || op.functional_args.is_some())
        {
            return Err(err(
                "functional_op/functional_args are only valid for 'functional' indexes".to_string(),
            ));
        }
        // 9. `include` (covering index) is only meaningful for sorted btree indexes.
        if !op.include.is_empty() && non_btree {
            return Err(err(format!(
                "`include` is not supported for '{}' indexes; covering fields are \
                 only valid for sorted indexes",
                itype.unwrap()
            )));
        }

        if op.index_type.as_deref().is_some_and(|t| t != "btree") {
            table
                .create_index_v2(op)
                .await
                .map_err(|e| err(e.to_string()))?;
            return Ok(admin_result(mpack!({
                "created_index": @(QueryValue::Str(op.create_index.clone())),
                "table": @(QueryValue::Str(op.table.clone())),
                "index_type": @(op.index_type.as_deref().map(|t| QueryValue::Str(t.to_string())).unwrap_or(QueryValue::Null)),
            })));
        }

        if op.sorted && op.unique {
            return Err(err("Index cannot be both sorted and unique".to_string()));
        }
        if !op.include.is_empty() && !op.sorted {
            return Err(err("include is only valid for sorted indexes".to_string()));
        }
        if op.sorted {
            if op.fields.len() != 1 {
                return Err(err(
                    "Sorted index requires exactly one field (composite TBD)".to_string(),
                ));
            }
            table
                .create_sorted_index_with_include(&op.create_index, &path_refs, include_names)
                .await
                .map_err(|e| err(e.to_string()))?;
        } else if op.unique {
            table
                .create_unique_index(&op.create_index, &path_refs)
                .await
                .map_err(|e| err(e.to_string()))?;
        } else {
            table
                .create_index(&op.create_index, &path_refs)
                .await
                .map_err(|e| err(e.to_string()))?;
        }

        Ok(admin_result(mpack!({
            "created_index": @(QueryValue::Str(op.create_index.clone())),
            "table": @(QueryValue::Str(op.table.clone())),
            "unique": @(QueryValue::Bool(op.unique)),
            "sorted": @(QueryValue::Bool(op.sorted)),
        })))
    }

    pub(super) async fn handle_drop_index(
        &self,
        op: &crate::query::admin::DropIndexOp,
    ) -> Result<QueryResult, BatchError> {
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

        // Auth runs BEFORE the if_exists existence probe: an unauthorized
        // caller must not be able to learn whether an index/table/db they have
        // no rights to query exists, by toggling if_exists and observing the
        // distinguishable outcomes (silent {"existed": false} no-op vs
        // access_denied). This is a pre-auth existence oracle otherwise.
        self.shamir
            .authorize_access(
                &self.actor,
                &ResourcePath::table(self.db_name.clone(), op.repo.clone(), op.table.clone()),
                Action::Write,
            )
            .await
            .map_err(err_access)?;

        // if_exists early-exit: missing db, table, or index → no-op.
        //
        // Existence is checked across ALL FOUR index mechanisms (base_index
        // regular, base_index unique, sorted, index2) — `DROP INDEX <name>` has
        // no `index_type` hint on the wire (see `DropIndexOp`), so the name
        // alone must be resolved. Before this, an index2 / sorted index of
        // the same name would be reported as "does not exist" and silently
        // no-op'd even though it does.
        if op.if_exists {
            let db_opt = self.shamir.get_db(&self.db_name);
            let table_opt = match &db_opt {
                Some(db) => db.get_table(&op.repo, &op.table).await.ok(),
                None => None,
            };
            let index_exists = match &table_opt {
                Some(table) => {
                    table.index_exists(&op.drop_index).await
                        || table.unique_index_exists(&op.drop_index).await
                        || table.sorted_index_exists(&op.drop_index).await
                        || table.index2_exists(&op.drop_index).await
                }
                None => false,
            };
            if !index_exists {
                return Ok(admin_result(mpack!({
                    "dropped_index": @(QueryValue::Str(op.drop_index.clone())),
                    "existed": false,
                })));
            }
        }

        let db = self
            .shamir
            .get_db(&self.db_name)
            .ok_or_else(|| err(format!("Database '{}' not found", self.db_name)))?;
        let table = db
            .get_table(&op.repo, &op.table)
            .await
            .map_err(|e| err(e.to_string()))?;

        // R0-C (#1010, #1025): refuse instead of silently resolving when
        // `op.drop_index` is a PRE-EXISTING cross-family collision. Index names
        // are now globally unique per table across all four families (regular
        // hash, unique hash, sorted, index2), so a name can exist in at most one
        // family. This guard detects and refuses legacy collisions (only
        // reachable on tables that acquired them before #1010's CREATE-time
        // preflight landed). Mirrors TableManager::rename_index's exact
        // classification pattern.
        let is_regular = table.index_exists(&op.drop_index).await;
        let is_unique = table.unique_index_exists(&op.drop_index).await;
        let is_sorted = table.sorted_index_exists(&op.drop_index).await;
        let is_index2 = table.index2_exists(&op.drop_index).await;
        let matching_families = [is_regular, is_unique, is_sorted, is_index2]
            .iter()
            .filter(|&&m| m)
            .count();
        if matching_families > 1 {
            return Err(err_code(
                "cross_family_collision",
                format!(
                    "index '{}' exists in {matching_families} different index families \
                     on table '{}' (a pre-existing cross-family name collision) — DROP \
                     INDEX cannot safely resolve which one to drop. Run \
                     TableManager::verify() to see the affected families, then drop the \
                     colliding sibling(s) individually.",
                    op.drop_index, op.table
                ),
            ));
        }

        // Defect 4 (#1069): Use client-supplied request_id as op_id if present,
        // otherwise mint a new one. This enables idempotent retry and correlation
        // even if the response is lost (crash or disconnect).
        let op_id = op.request_id.unwrap_or_default();

        // Defect 1 (#1069): Idempotent retry check — if a status record already
        // exists for this op_id (from a previous send of the same request),
        // short-circuit and return the existing status instead of re-executing.
        if let Ok(Some(existing_status)) = table.info_store_read_view().read_op_status(&op_id).await
        {
            // An existing status means this op_id was already processed.
            // Return a response with the existing op_id and let polling determine the outcome.
            return admin_result_with_op_id(
                mpack!({
                    "dropped_index": @(QueryValue::Str(op.drop_index.clone())),
                    "existed": @(QueryValue::Bool(matches!(existing_status.state,
                        DdlOpState::Succeeded { .. } |
                        DdlOpState::SucceededViaCrashRecovery { .. }))),
                }),
                op_id,
            );
        }

        // Determine the operation kind for status logging.
        // We need to know the family before the mutation for the InProgress write.
        let kind = if is_unique {
            DdlOpKind::DropUniqueHashIndex {
                index_name: op.drop_index.clone(),
            }
        } else if is_index2 {
            DdlOpKind::DropIndex2 {
                index_name: op.drop_index.clone(),
            }
        } else if is_regular {
            DdlOpKind::DropHashIndex {
                index_name: op.drop_index.clone(),
            }
        } else if is_sorted {
            DdlOpKind::DropSortedIndex {
                index_name: op.drop_index.clone(),
            }
        } else {
            // No index exists in any family — if_exists is false (otherwise
            // the early-exit guard above would have returned), so this is a
            // hard error, mirroring DROP TABLE's semantics.
            return Err(err_code(
                "index_not_found",
                format!(
                    "index '{}' not found on table '{}'",
                    op.drop_index, op.table
                ),
            ));
        };

        // Defect 1 (#1069): Write InProgress status BEFORE the first mutating step.
        // This is the crash-safe contract: if the process crashes after this write
        // and before the mutation completes, recovery will finish the op.
        let in_progress_status = DdlOpStatus {
            op_id,
            kind: kind.clone(),
            state: DdlOpState::InProgress,
        };
        let repo_instance = db
            .get_repo(&op.repo)
            .ok_or_else(|| err(format!("Repository '{}' not found", op.repo)))?;
        let permit = repo_instance
            .write_domain()
            .admit()
            .await
            .map_err(|e| err(e.to_string()))?;
        if let Err(e) = table
            .write_ddl_op_status_admitted(&in_progress_status, &permit)
            .await
        {
            // If we can't write InProgress, we have no choice but to continue:
            // the mutation will happen, and we'll try to write Succeeded after.
            // Log the error loudly so operators know the crash-safety contract is weakened.
            error!(
                "DDL op #1069: failed to write InProgress status for DROP INDEX '{}': {}. \
                 Crash-safety contract weakened — if this process crashes before Succeeded \
                 is written, polling will not find the op.",
                op.drop_index, e
            );
        }
        // Release repo admission BEFORE the DDL itself re-admits — the
        // repository write mutex is non-reentrant (tokio::sync::Mutex).
        drop(permit);

        // Dispatch to the ONE matching family's drop call — the server now
        // resolves the index family from the catalog, not from the client's
        // `op.unique` hint. This matches TableManager::rename_index's pattern.
        // Safe to short-circuit: the guard above already refused if MORE THAN
        // ONE family matched, so at most one of these can be true.
        let removed = if is_regular {
            table
                .drop_index(&op.drop_index, Some(op_id))
                .await
                .map_err(|e| err(e.to_string()))?
        } else if is_unique {
            table
                .drop_unique_index(&op.drop_index, Some(op_id))
                .await
                .map_err(|e| err(e.to_string()))?
        } else if is_sorted {
            table
                .drop_sorted_index(&op.drop_index, Some(op_id))
                .await
                .map_err(|e| err(e.to_string()))?
        } else if is_index2 {
            table
                .drop_index2(&op.drop_index, Some(op_id))
                .await
                .map_err(|e| err(e.to_string()))?
        } else {
            // Unreachable: the `kind` determination block above already
            // returned early when no family matched. If we reach here,
            // it's a programmer bug.
            unreachable!("drop_index dispatch reached else branch despite kind match");
        };

        // #1069 round 2: Terminal status is now written INSIDE IndexManager BEFORE
        // tombstone clear. No redundant write needed here — drop_index/drop_unique_index/
        // drop_index2 already wrote it durably before their own clear_from_dropping call.
        // #1067: the sorted family now follows the same pattern — its terminal
        // status is written inside SortedIndexManager::drop_index, BEFORE its
        // own tombstone clear, using the DropSortedIndex DdlOpKind classified
        // above (no more DropHashIndex fallback).

        admin_result_with_op_id(
            mpack!({
                "dropped_index": @(QueryValue::Str(op.drop_index.clone())),
                "existed": @(QueryValue::Bool(removed)),
            }),
            op_id,
        )
    }

    pub(super) async fn handle_rename_index(
        &self,
        batch_op: &BatchOp,
    ) -> Result<QueryResult, BatchError> {
        let BatchOp::RenameIndex(op) = batch_op else {
            unreachable!("handle_rename_index called with non-RenameIndex op");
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

        // Auth runs BEFORE the if_exists existence probe: an unauthorized
        // caller must not be able to learn whether an index/table/db they have
        // no rights to query exists, by toggling if_exists and observing the
        // distinguishable outcomes (silent {"existed": false} no-op vs
        // access_denied). This is a pre-auth existence oracle otherwise.
        // Write on the parent table (rename mutates the index's identity).
        // Mirrors the index create/drop auth path.
        self.shamir
            .authorize_access(
                &self.actor,
                &ResourcePath::table(self.db_name.clone(), op.repo.clone(), op.table.clone()),
                Action::Write,
            )
            .await
            .map_err(err_access)?;

        // if_exists early-exit: missing db, table, or source index → no-op.
        //
        // Mirrors handle_drop_index's early-exit guard.
        // Existence is checked across ALL FOUR index mechanisms (base_index
        // regular, base_index unique, sorted, index2) because RenameIndexOp
        // carries no index_type hint — the source name alone must be
        // resolved before deciding to short-circuit.
        if op.if_exists {
            let db_opt = self.shamir.get_db(&self.db_name);
            let table_opt = match &db_opt {
                Some(db) => db.get_table(&op.repo, &op.table).await.ok(),
                None => None,
            };
            let index_exists = match &table_opt {
                Some(table) => {
                    table.index_exists(&op.rename_index).await
                        || table.unique_index_exists(&op.rename_index).await
                        || table.sorted_index_exists(&op.rename_index).await
                        || table.index2_exists(&op.rename_index).await
                }
                None => false,
            };
            if !index_exists {
                return Ok(admin_result(mpack!({
                    "renamed_index": @(QueryValue::Str(op.rename_index.clone())),
                    "existed": false,
                })));
            }
        }

        let db = self
            .shamir
            .get_db(&self.db_name)
            .ok_or_else(|| err(format!("Database '{}' not found", self.db_name)))?;
        let table = db
            .get_table(&op.repo, &op.table)
            .await
            .map_err(|e| err(e.to_string()))?;

        // Defect 4 (#1069): Use client-supplied request_id as op_id if present,
        // otherwise mint a new one. This enables idempotent retry and correlation
        // even if the response is lost (crash or disconnect).
        let op_id = op.request_id.unwrap_or_default();

        // Defect 1 (#1069): Idempotent retry check — if a status record already
        // exists for this op_id (from a previous send of the same request),
        // short-circuit and return the existing status instead of re-executing.
        if let Ok(Some(existing_status)) = table.info_store_read_view().read_op_status(&op_id).await
        {
            // An existing status means this op_id was already processed.
            // Return a response with the existing op_id and let polling determine the outcome.
            return admin_result_with_op_id(
                mpack!({
                    "renamed_index": @(QueryValue::Str(op.rename_index.clone())),
                    "to": @(QueryValue::Str(op.to.clone())),
                    "table": @(QueryValue::Str(op.table.clone())),
                    "repo": @(QueryValue::Str(op.repo.clone())),
                    "existed": @(QueryValue::Bool(matches!(existing_status.state,
                        DdlOpState::Succeeded { .. } |
                        DdlOpState::SucceededViaCrashRecovery { .. }))),
                }),
                op_id,
            );
        }

        // Determine the operation kind BEFORE the mutation.
        //
        // #1067: resolve ALL FOUR families the same way `handle_drop_index`
        // does a few dozen lines above (via the catalog, not just
        // `is_unique`) — before this fix, `is_regular`/`is_sorted`/
        // `is_index2` all silently collapsed into the `RenameHashIndex`
        // fallback, misreporting a sorted or index2 rename as a hash rename.
        // Mirrors `handle_drop_index`'s cross-family-collision guard
        // reasoning: at most one of these can be true for a name that isn't
        // a pre-existing legacy collision (R0-C, #1010/#1025).
        let is_regular = table.index_exists(&op.rename_index).await;
        let is_unique = table.unique_index_exists(&op.rename_index).await;
        let is_sorted = table.sorted_index_exists(&op.rename_index).await;
        let is_index2 = table.index2_exists(&op.rename_index).await;
        let matching_families = [is_regular, is_unique, is_sorted, is_index2]
            .iter()
            .filter(|&&m| m)
            .count();
        if matching_families > 1 {
            return Err(err_code(
                "cross_family_collision",
                format!(
                    "index '{}' exists in {matching_families} different index families \
                     on table '{}' (a pre-existing cross-family name collision) — RENAME \
                     INDEX cannot safely resolve which one to rename. Run \
                     TableManager::verify() to see the affected families, then rename or \
                     drop the colliding sibling(s) individually.",
                    op.rename_index, op.table
                ),
            ));
        }
        let kind = if is_unique {
            DdlOpKind::RenameUniqueHashIndex {
                old_name: op.rename_index.clone(),
                new_name: op.to.clone(),
            }
        } else if is_sorted {
            DdlOpKind::RenameSortedIndex {
                old_name: op.rename_index.clone(),
                new_name: op.to.clone(),
            }
        } else if is_index2 {
            DdlOpKind::RenameIndex2 {
                old_name: op.rename_index.clone(),
                new_name: op.to.clone(),
            }
        } else {
            // Falls back to RenameHashIndex only for the actual hash family
            // (is_regular) — or when NONE of the four families match, which
            // means `table.rename_index` below will itself error with "index
            // not found" (matching the pre-existing behavior: this dispatch
            // handler doesn't special-case that case, `rename_index` does).
            DdlOpKind::RenameHashIndex {
                old_name: op.rename_index.clone(),
                new_name: op.to.clone(),
            }
        };

        // Defect 1 (#1069): Write InProgress status BEFORE the first mutating step.
        // This is the crash-safe contract: if the process crashes after this write
        // and before the mutation completes, recovery will finish the op.
        let in_progress_status = DdlOpStatus {
            op_id,
            kind: kind.clone(),
            state: DdlOpState::InProgress,
        };
        let repo_instance = db
            .get_repo(&op.repo)
            .ok_or_else(|| err(format!("Repository '{}' not found", op.repo)))?;
        let permit = repo_instance
            .write_domain()
            .admit()
            .await
            .map_err(|e| err(e.to_string()))?;
        if let Err(e) = table
            .write_ddl_op_status_admitted(&in_progress_status, &permit)
            .await
        {
            // If we can't write InProgress, we have no choice but to continue:
            // the mutation will happen, and we'll try to write Succeeded after.
            // Log the error loudly so operators know the crash-safety contract is weakened.
            error!(
                "DDL op #1069: failed to write InProgress status for RENAME INDEX '{} → '{}': {}. \
                 Crash-safety contract weakened — if this process crashes before Succeeded \
                 is written, polling will not find the op.",
                op.rename_index, op.to, e
            );
        }
        // Release repo admission BEFORE the DDL itself re-admits — the
        // repository write mutex is non-reentrant (tokio::sync::Mutex).
        drop(permit);

        table
            .rename_index(&op.rename_index, &op.to, Some(op_id))
            .await
            .map_err(|e| err_code("rename_index_failed", e.to_string()))?;

        // #1069 round 2: Terminal status is now written INSIDE TableManager::rename_index
        // BEFORE tombstone clear (clear_from_renaming). No redundant write needed here.

        admin_result_with_op_id(
            mpack!({
                "renamed_index": @(QueryValue::Str(op.rename_index.clone())),
                "to": @(QueryValue::Str(op.to.clone())),
                "table": @(QueryValue::Str(op.table.clone())),
                "repo": @(QueryValue::Str(op.repo.clone())),
                "existed": @(QueryValue::Bool(true)),
            }),
            op_id,
        )
    }
}
