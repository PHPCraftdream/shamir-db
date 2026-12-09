use crate::table_manager::TableManager;
use crate::validator_bound::{BatchFkCache, ValidatorFkCtx};
use crate::write::set::execute::project_query_value;
use crate::write::write_helpers::{
    apply_defaults, apply_transforms, make_layered_interner, resolve_computed_record,
    validator_failure_to_db_error,
};
use crate::TableResolver;
use bytes::Bytes;
use rustc_hash::FxHashMap;
use rustc_hash::FxHashSet;
use shamir_engine_query::query::write::{ConflictAction, InsertOp, InsertedRecord, WriteResult};
use shamir_engine_validator::validator::WriteOp;
use shamir_index::base_index::index_definition::IndexDefinition;
use shamir_index::base_index::index_info_item::IndexInfoItem;
use shamir_index::state::IndexState;
use shamir_storage::error::{DbError, DbResult};
use shamir_types::access::Actor;
use shamir_types::codecs::interned::{
    query_value_to_storage_bytes_into, record_view_deintern_with,
};
use shamir_types::codecs::CodecError;
use shamir_types::core::interner::{Interner, InternerKey};
use shamir_types::record_view::RecordView;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::QueryValue;
use shamir_wasm_host::builtin_scalars;
use std::borrow::Cow;
use std::cell::RefCell;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

// INSERT ON-CONFLICT SELECT (atomic get-or-create)

/// Bundled per-call parameters for [`TableManager::execute_insert_tx_on_conflict`].
pub(crate) struct OnConflictCtx<'a> {
    pub(super) op: &'a InsertOp,
    pub(super) target: &'a ResolvedConflictTarget,
    pub(super) return_result: bool,
    pub(super) resolver: Option<&'a dyn TableResolver>,
    pub(super) actor: &'a Actor,
    pub(super) start: Instant,
}

/// A validated `InsertOp.on_conflict` target: the one READY unique index
/// whose field SET equals `target` (order-independent; multiple exact
/// matches rejected as ambiguous). Declarative `unique` rules are admitted
/// via their backing single-field unique index — which must be a physical
/// UNIQUE index, not a regular index behind a schema `unique` rule (B.4).
pub(crate) struct ResolvedConflictTarget {
    /// Interned name of the matched unique index (probe key).
    pub(crate) name_interned: u64,
    /// The index's field set as NAMES (for the presence check).
    pub(crate) fields: Vec<String>,
    /// The index's interned field paths (probe key extraction).
    pub(crate) paths: Vec<IndexInfoItem>,
}

impl TableManager {
    /// Resolve and validate `op.on_conflict` (None when absent; typed
    /// `DbError::Validation`, NO side effects). Contract: `target` non-empty,
    /// duplicate-free, fields interned, and the exact SET (order-independent)
    /// of exactly ONE READY unique index (subset/superset/ambiguous
    /// rejected). Declarative `unique` fields are admitted via their backing
    /// unique index; a regular-only backing is a typed refusal (B.4).
    pub(crate) fn resolve_on_conflict_target(
        &self,
        op: &InsertOp,
        interner: &Interner,
    ) -> DbResult<Option<ResolvedConflictTarget>> {
        let Some(conflict) = op.on_conflict.as_ref() else {
            return Ok(None);
        };
        // `ConflictAction` has exactly one variant today; the match keeps
        // future actions a compile error here.
        match conflict.action {
            ConflictAction::Select => {}
        }

        if conflict.target.is_empty() {
            return Err(DbError::Validation(
                "on_conflict.target must be non-empty".to_string(),
            ));
        }
        let mut seen: FxHashSet<&str> = FxHashSet::default();
        for name in &conflict.target {
            if !seen.insert(name.as_str()) {
                return Err(DbError::Validation(format!(
                    "on_conflict.target contains duplicate field '{name}'"
                )));
            }
        }

        let mut target_path: Vec<u64> = Vec::with_capacity(conflict.target.len());
        for name in &conflict.target {
            let Some(key) = interner.get_ind(name.as_str()) else {
                return Err(DbError::Validation(format!(
                    "on_conflict.target field '{name}' is not an interned field of table '{}'",
                    self.name()
                )));
            };
            target_path.push(key.id());
        }

        // Exact SET match (order-independent) against READY unique index
        // definitions; more than one exact match is ambiguous — reject
        // (either index would answer the probe, but their postings are not
        // provably equivalent, so owner lookups stay unambiguous).
        // D2 nested-path rule: a composite unique index matches only when
        // EVERY path item is single-segment; nested (multi-segment) path
        // items are skipped, NEVER flattened (target = field names).
        let mut matched: Option<IndexDefinition> = None;
        let t = &conflict.target;
        let mut target_sorted = target_path.clone();
        target_sorted.sort_unstable();
        for def in self.index_manager.iter_unique_indexes() {
            if def.state != IndexState::Ready {
                continue;
            }
            let mut def_ids: Vec<u64> = Vec::with_capacity(def.paths.len());
            let mut matchable = true;
            for item in &def.paths {
                if item.path.len() != 1 {
                    matchable = false;
                    break;
                }
                def_ids.push(item.path[0]);
            }
            if !matchable {
                continue;
            }
            def_ids.sort_unstable();
            if def_ids == target_sorted {
                if matched.is_some() {
                    return Err(DbError::Validation(format!(
                        "on_conflict.target {t:?} matches multiple ready unique indexes of \
                         table '{}'; the target must be unambiguous",
                        self.name()
                    )));
                }
                matched = Some(def);
            }
        }
        if let Some(def) = matched {
            let fields = conflict.target.clone();
            return Ok(Some(ResolvedConflictTarget {
                name_interned: def.name_interned,
                fields,
                paths: def.paths.clone(),
            }));
        }

        // B.4 — a regular (non-unique) index backing is a typed refusal
        // naming the missing unique index: DDL's `validate_unique_indexes`
        // accepts regular indexes, so a `unique` rule can sit on a
        // regular-only field.
        for def in self.index_manager.iter_indexes() {
            if def.state != IndexState::Ready
                || def.paths.len() != 1
                || def.paths[0].path.len() != 1
                || target_sorted.len() != 1
                || def.paths[0].path[0] != target_sorted[0]
            {
                continue;
            }
            let name = interner
                .get_str(&InternerKey::new(def.name_interned))
                .map(|s| s.to_string())
                .unwrap_or_else(|| def.name_interned.to_string());
            return Err(DbError::Validation(format!(
                "on_conflict.target {t:?} of table '{}' is backed only by the REGULAR \
                 index '{name}'; on_conflict requires a ready UNIQUE index over the same \
                 field set (a regular index cannot arbitrate conflicts)",
                self.name()
            )));
        }

        // No ready unique index matched; mention the schema-rule surface.
        let mut rule_paths: Vec<String> = Vec::new();
        if let Some(registry) = self.validator_registry_ref() {
            for binding in self.validator_bindings().iter() {
                if let Some(validator) = registry.get_by_id(&binding.validator_id) {
                    if let Some(rules) = validator.as_schema_rules() {
                        rule_paths.extend(rules.iter().map(|r| r.path.join(".")));
                    }
                }
            }
        }
        let rules_note = if rule_paths.is_empty() {
            String::new()
        } else {
            format!(
                "; schema rules bound: {rule_paths:?} — a schema `unique` rule alone is NOT \
                 sufficient: DDL only verifies a backing index exists, the target still \
                 requires a ready UNIQUE index"
            )
        };
        Err(DbError::Validation(format!(
            "on_conflict.target {:?} is not exactly the field set of a ready unique \
             index of table '{}'{rules_note}",
            conflict.target,
            self.name()
        )))
    }

    // Probe the TARGET key: return the committed posting owner and any
    // earlier staged claim of this tx (`tx.unique_guards`) separately.
    async fn probe_owner(
        &self,
        target: &ResolvedConflictTarget,
        view: &RecordView<'_>,
        tx: &shamir_tx::TxContext,
    ) -> DbResult<(Option<RecordId>, Option<RecordId>, Bytes)> {
        let token = self.table_token();
        match self
            .index_manager
            .probe_unique_posting(target.name_interned, view)
            .await?
        {
            Some((committed_owner, key)) => {
                let guard_owner = tx
                    .unique_guards
                    .iter()
                    .find(|g| g.table_token == token && g.index_key == key)
                    .map(|g| g.owner);
                Ok((committed_owner, guard_owner, key))
            }
            None => Ok((None, None, Bytes::new())),
        }
    }

    /// Full tx INSERT for `InsertOp.on_conflict` (`ConflictAction::Select`).
    ///
    /// Phase A probes each record FIRST via a TARGET-ONLY projection against
    /// committed state, earlier staged claims of this tx (`tx.unique_guards`),
    /// and same-op duplicates; absent candidates are resolved/interned/
    /// validated BEFORE any staging; Phase B stages them in ONE
    /// `insert_tx_many_bytes` call (row errors stage nothing). A failed
    /// attempt leaks NOTHING: candidate names intern ONLY into the tx overlay
    /// (never base, even on implicit txs — see below); conflicted rows leave
    /// no referenced ids, validators, staging, or counter. `affected` counts
    /// inserted rows only.
    ///
    /// B.1 — the probe→stage interval is CLOSED by lock, not retried: the
    /// F-48b writer barrier posture (mirrored from `table_manager_crud.rs`)
    /// holds `unique_write_lock` across Phases A+B, and every committer
    /// acquires the SAME lock before its commit-time unique re-validation,
    /// so a stage-time TARGET-key `DuplicateKey` is impossible; nothing is
    /// swallowed or string-classified; duplicates from a DIFFERENT unique
    /// index still propagate untouched. A commit-time unique loss surfaces
    /// at the engine's commit re-validation — the retry layer's safe
    /// re-execute case. B.3 — `begin_write_barrier` (repo admission +
    /// barrier bit) is deliberately NOT used mid-op; deadlock-free: we hold
    /// only `unique_write_lock` and wait only on committed-index reads +
    /// tx-local staging; Phase-A validators are read-only.
    pub(crate) async fn execute_insert_tx_on_conflict(
        &self,
        ctx: OnConflictCtx<'_>,
        tx: &mut shamir_tx::TxContext,
    ) -> DbResult<WriteResult> {
        let op = ctx.op;
        let target = ctx.target;
        let return_result = ctx.return_result;
        let resolver = ctx.resolver;
        let actor = ctx.actor;
        let start = ctx.start;
        let interner = self.interner().get().await?;
        // ON-CONFLICT CANDIDATES INTERN OVERLAY-ONLY, EVEN ON IMPLICIT TXS
        // (`intern_to_base` deliberately NOT `tx.implicit`): base interning
        // would leak a commit-time loser's names into the SHARED base
        // interner (tx-local overlay; no `tx.interner_deltas` here).
        let defaults = self.schema_defaults();
        let transforms = self.schema_transforms();
        let now_ns: u64 = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos() as u64;
        // Target-only intern fn: already-interned ids ONLY (no touch, no
        // overlay); non-target fields never reach the interner.
        let intern_existing = |key: &str| -> Result<InternerKey, CodecError> {
            interner.get_ind(key).ok_or_else(|| {
                CodecError::Encode(format!(
                    "on_conflict probe: target field '{key}' has no interned id"
                ))
            })
        };
        let fk_cache = BatchFkCache::new();
        let mut scratch = Vec::new();

        // B.1/B.3 — writer barrier posture (F-48b, mirrored from
        // `table_manager_crud.rs`): enter the drain set BEFORE reading the
        // barrier flag; on the slow path exit it and hold
        // `unique_write_lock` across Phases A+B (always set here).
        let mut drain_guard = Some(self.writer_drain.enter_writer());
        let _uwl = if self.needs_write_barrier() {
            drop(drain_guard.take());
            Some(self.unique_write_lock.lock().await)
        } else {
            None
        };
        // Existing = conflict resolved; Insert/Duplicate(slot) = the absent
        // candidate at pending[slot] (or its same-target duplicate).
        enum Plan {
            Existing { id: RecordId, bytes: Bytes },
            Insert(usize),
            Duplicate(usize),
        }
        let mut plans: Vec<Plan> = Vec::with_capacity(op.values.len());
        // Per-candidate pending insert slot: canonical target-key bytes,
        // staging bytes, resolved fields for RETURNING.
        struct PendingCandidate<'a> {
            bytes: Bytes,
            resolved: Option<Cow<'a, QueryValue>>,
        }
        let mut pending: Vec<PendingCandidate<'_>> = Vec::with_capacity(op.values.len());
        let mut pending_by_canonical: FxHashMap<Vec<u8>, usize> = FxHashMap::default();

        for (i, value) in op.values.iter().enumerate() {
            let QueryValue::Map(map) = value else {
                return Err(DbError::Validation(format!(
                    "on_conflict record {i} is not a map"
                )));
            };
            let mut probe_map = shamir_collections::TMap::default();
            for field in &target.fields {
                match map.get(field.as_str()) {
                    Some(v) => {
                        probe_map.insert(field.clone(), v.clone());
                    }
                    None => {
                        return Err(DbError::Validation(format!(
                            "on_conflict record {i} is missing target field '{field}'"
                        )));
                    }
                }
            }
            let probe_value = QueryValue::Map(probe_map);
            let probe_bytes =
                query_value_to_storage_bytes_into(&probe_value, &intern_existing, &mut scratch)
                    .map_err(DbError::from)?;
            let probe_view = RecordView::new(probe_bytes.as_ref())
                .map_err(|e| DbError::Codec(format!("on_conflict probe RecordView: {e}")))?;
            let canonical = shamir_index::base_index::index_keys::canonical_from_record(
                &probe_view,
                &target.paths,
            );
            let mut plan: Option<Plan> = None;
            if let Some(canonical) = canonical.as_ref() {
                // Same-op duplicate of a pending absent candidate.
                if let Some(slot) = pending_by_canonical.get(canonical) {
                    plan = Some(Plan::Duplicate(*slot));
                }
            }
            if plan.is_none() && canonical.is_some() {
                let (committed_owner, guard_owner, _key) =
                    self.probe_owner(target, &probe_view, tx).await?;
                if let Some(owner) = committed_owner.or(guard_owner) {
                    if let Some(bytes) = self.read_one_tx_bytes(owner, Some(tx)).await? {
                        plan = Some(Plan::Existing { id: owner, bytes });
                    } else {
                        // A staged removal frees this key within the tx and
                        // must not be overridden by a committed-state read.
                        let staged_removed = tx
                            .write_set
                            .get(&self.table_token())
                            .and_then(|staging| staging.staged_op(owner.as_bytes()))
                            .is_some_and(|kind| {
                                matches!(kind, shamir_tx::staging_store::StagedKind::Removed)
                            });
                        // An implicit batch may have begun before the owner
                        // committed. Its unique-index probe runs under UWL
                        // against current state, so use that same committed
                        // state for resolving the owner. Interactive txs
                        // remain strictly snapshot-bound.
                        if tx.implicit && !staged_removed {
                            if let Some(bytes) = self.read_one_tx_bytes(owner, None).await? {
                                plan = Some(Plan::Existing { id: owner, bytes });
                            }
                        }
                    }
                    // Otherwise the owner was staged-removed in this tx, or
                    // an explicit tx cannot see it at its snapshot: key is
                    // treated as available and normal staging/validation
                    // decides whether the unique claim is viable.
                }
            }
            // Proven absent — full pipeline, THIS row only (errors abort the
            // whole op before ANY staging).
            if plan.is_none() {
                let mut resolved: Cow<'_, QueryValue> = resolve_computed_record(value, interner)
                    .map_err(shamir_storage::error::DbError::Codec)?;
                if !defaults.is_empty() {
                    apply_defaults(resolved.to_mut(), &defaults);
                }
                if !transforms.is_empty() {
                    apply_transforms(
                        resolved.to_mut(),
                        &transforms,
                        builtin_scalars(),
                        now_ns,
                        true,
                    );
                }
                // Sync scope: the RefCell caches and the intern closure that
                // borrows them must not live across the validator `.await`
                // below (the future has to stay `Send`).
                let bytes = {
                    let layered = make_layered_interner(interner, tx);
                    let layered_failure = RefCell::new(None);
                    let row_referenced: RefCell<Vec<u64>> = RefCell::new(Vec::new());
                    let cache: RefCell<FxHashMap<String, InternerKey>> =
                        RefCell::new(FxHashMap::default());
                    let intern_fn = |key: &str| -> Result<InternerKey, CodecError> {
                        {
                            let c = cache.borrow();
                            if let Some(ik) = c.get(key) {
                                return Ok(ik.clone());
                            }
                        }
                        // Overlay-only (never `interner.touch_ind`): see the
                        // fn doc — a failed attempt must drop its names.
                        let ik = layered
                            .try_touch_sync(key)
                            .map(shamir_types::core::interner::InternerKey::new)
                            .map_err(|error| {
                                *layered_failure.borrow_mut() = Some(error);
                                CodecError::Encode("layered interner failure".to_string())
                            })?;
                        row_referenced.borrow_mut().push(ik.id());
                        cache.borrow_mut().insert(key.to_string(), ik.clone());
                        Ok(ik)
                    };
                    let bytes =
                        query_value_to_storage_bytes_into(&resolved, &intern_fn, &mut scratch)
                            .map_err(|error| {
                                if let Some(typed) = layered_failure.borrow_mut().take() {
                                    DbError::from(CodecError::Interner(typed))
                                } else {
                                    DbError::from(error)
                                }
                            })?;
                    for id in row_referenced.into_inner() {
                        tx.referenced_interner_ids.insert(id, ());
                    }
                    bytes
                };
                self.run_validators_qv(
                    WriteOp::Insert,
                    Some(&resolved),
                    None,
                    actor,
                    Some(tx),
                    ValidatorFkCtx {
                        resolver,
                        fk_cache: Some(&fk_cache),
                    },
                )
                .await
                .map_err(validator_failure_to_db_error)?;
                if let Some(c) = canonical.as_ref() {
                    pending_by_canonical.insert(c.clone(), pending.len());
                }
                pending.push(PendingCandidate {
                    bytes,
                    resolved: Some(resolved),
                });
                plan = Some(Plan::Insert(pending.len() - 1));
            }
            plans.push(plan.expect("plan set by both branches above"));
        }

        // Phase B: ONE batched stage of all absent candidates. B.1: the
        // probe→stage interval is serialized by `unique_write_lock`, so a
        // stage-time `DuplicateKey` here can only name a DIFFERENT unique
        // index — it propagates untouched.
        let mut slot_ids: Vec<RecordId> = Vec::with_capacity(pending.len());
        if !pending.is_empty() {
            let staged_bytes: Vec<Bytes> = pending
                .iter()
                .map(|candidate| candidate.bytes.clone())
                .collect();
            slot_ids = self.insert_tx_many_bytes(&staged_bytes, tx).await?;
        }
        drop(_uwl);
        drop(drain_guard);

        // Phase C: resolve rows in input order.
        if !slot_ids.is_empty() {
            self.mark_staged_ids_captured(tx);
        }
        let mut affected: u64 = 0;
        let mut records: Vec<InsertedRecord> = Vec::new();
        let decode_existing = |bytes: &Bytes| -> DbResult<QueryValue> {
            let view = RecordView::new(bytes.as_ref()).map_err(|e| {
                DbError::Validation(format!("on_conflict: malformed row bytes: {e}"))
            })?;
            // The same overlay-aware view that staging allocated ids through.
            let layered = shamir_tx::LayeredInterner::Layered {
                base: interner,
                overlay: &tx.interner_overlay,
                next_overlay_id: &tx.next_overlay_id,
            };
            let resolve = |id| layered.get_str(id);
            Ok(record_view_deintern_with(&view, &resolve)?)
        };
        for plan in plans {
            match plan {
                Plan::Existing { id, bytes } => {
                    if return_result {
                        let fields = decode_existing(&bytes)?;
                        records.push(InsertedRecord {
                            id: Some(id),
                            fields,
                        });
                    }
                }
                Plan::Insert(slot) => {
                    let rid = slot_ids[slot];
                    affected += 1;
                    if return_result {
                        let resolved = pending[slot].resolved.take().ok_or_else(|| {
                            DbError::Validation(
                                "on_conflict: inserted row without resolved fields".to_string(),
                            )
                        })?;
                        records.push(InsertedRecord {
                            id: Some(rid),
                            fields: resolved.into_owned(),
                        });
                    }
                }
                Plan::Duplicate(slot) => {
                    let rid = slot_ids[slot];
                    let bytes = self
                        .read_one_tx_bytes(rid, Some(tx))
                        .await?
                        .ok_or_else(|| {
                            DbError::Validation(
                                "on_conflict: same-op staged row vanished".to_string(),
                            )
                        })?;
                    if return_result {
                        let fields = decode_existing(&bytes)?;
                        records.push(InsertedRecord {
                            id: Some(rid),
                            fields,
                        });
                    }
                }
            }
        }
        // Optional RETURNING projection — applies to existing rows too.
        if return_result {
            if let Some(fields) = op.select.as_ref().and_then(|s| s.fields.as_deref()) {
                for rec in records.iter_mut() {
                    rec.fields = project_query_value(rec.fields.clone(), Some(fields));
                }
            }
        }
        Ok(WriteResult {
            affected,
            records,
            execution_time_us: start.elapsed().as_micros() as u64,
        })
    }
}
