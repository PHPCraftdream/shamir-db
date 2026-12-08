use shamir_query_types::batch::BatchError;
use shamir_query_types::write::{ConflictAction, InsertConflict, InsertOp, SetOp};
use shamir_types::codecs::CodecError;
use shamir_types::core::interner::{Interner, InternerKey};
use shamir_types::types::common::{new_map_wc, TMap, TSet};
use shamir_types::types::value::QueryValue;

use crate::query::batch::executor_traits::BatchResolver;
use crate::query::TableRef;
use crate::table::TableManager;

/// B06 one-shot pause after graph acquisition, before an FK role decision.
/// Each Notify has one waiter; notify_one retains an early permit.
#[cfg(test)]
#[derive(Debug)]
pub(crate) struct FkRoleDecisionHook {
    pub(crate) reached: tokio::sync::Notify,
    pub(crate) resume: tokio::sync::Notify,
    pub(crate) armed: std::sync::atomic::AtomicBool,
}

#[cfg(test)]
impl FkRoleDecisionHook {
    pub(crate) fn new() -> Self {
        Self {
            reached: tokio::sync::Notify::new(),
            resume: tokio::sync::Notify::new(),
            armed: std::sync::atomic::AtomicBool::new(true),
        }
    }

    async fn fire(&self) {
        if self
            .armed
            .compare_exchange(
                true,
                false,
                std::sync::atomic::Ordering::AcqRel,
                std::sync::atomic::Ordering::Acquire,
            )
            .is_ok()
        {
            self.reached.notify_one();
            self.resume.notified().await;
        }
    }
}

// Installation assumes nextest's per-test process isolation, as do the
// existing cache seams. Uninstalled hooks never suspend the caller.
#[cfg(test)]
pub(crate) static TEST_PARENT_PRE_ROLE_DECISION_HOOK: std::sync::OnceLock<
    std::sync::Arc<FkRoleDecisionHook>,
> = std::sync::OnceLock::new();

#[cfg(test)]
pub(crate) static TEST_CHILD_PRE_ROLE_DECISION_HOOK: std::sync::OnceLock<
    std::sync::Arc<FkRoleDecisionHook>,
> = std::sync::OnceLock::new();

/// F-28 Step 5 (S3-C) — child-side hook: if `table_ref`'s table is flagged
/// (via `RepoCore::fk_reverse_cache`) as an FK child (it references some
/// OTHER table via a foreign key), require this tx's commit footprint to be
/// published for it, regardless of the tx's own isolation level.
///
/// This is the mechanism that makes a concurrent Serializable FK-parent
/// delete's phantom check (Phase 2-bis) have something to conflict against
/// even when THIS writer is plain Snapshot isolation (the overwhelming
/// common case for an autocommit insert/update) — see
/// `build_footprint_from_tx`'s widened gate in `shamir-tx`'s
/// `repo_tx_gate.rs`. Called at insert/update/set STAGING time, before the
/// write is staged, from both the explicit-tx and implicit-tx arms below —
/// any Snapshot-isolation writer touching an FK-child table needs its
/// footprint published, regardless of which path staged it.
///
/// **F-40: fail-CLOSED on discovery failure.** This hook is a correctness
/// precondition for the FK-race-closure guarantee (without a footprint
/// token, a concurrent Serializable FK-parent-delete's Phase 2-bis check has
/// nothing to conflict against — exactly the silent-corruption outcome S3-C
/// exists to prevent). So when FK-role discovery ITSELF fails — a
/// `resolve_repo` error, or a `get_or_build_snapshot` cache-build error —
/// the hook does NOT fall back to the permissive "assume not an FK child"
/// behavior; it widens the footprint UNCONDITIONALLY by calling
/// `TxContext::require_footprint_for` anyway. This is safe because a
/// `resolve_repo` failure here almost certainly means the SAME resolve will
/// also fail moments later for the actual write this hook precedes (the
/// table was just resolved by the caller; a transient failure tends to
/// recur on the very next FK-discovery call the write path needs), so the
/// operation is very likely to fail downstream regardless — the extra
/// footprint token is a no-practical-cost safety margin, not a source of
/// new spurious aborts on otherwise-healthy repos. A cache-build failure is
/// rarer still and would likewise recur on the next real FK-discovery call.
///
/// The first touch builds the repo graph. Entries and roles come from one
/// populated snapshot, unaffected by invalidation after acquisition.
pub(crate) async fn require_footprint_if_fk_child(
    resolver: &dyn BatchResolver,
    table_ref: &TableRef,
    table_token: u64,
    tx: &mut shamir_tx::TxContext,
) {
    let repo = match resolver.resolve_repo(&table_ref.repo).await {
        Ok(repo) => repo,
        Err(e) => {
            // F-40: fail CLOSED — discovery failed, so we cannot prove the
            // table is NOT an FK child. Widen the footprint unconditionally
            // rather than silently skipping the requirement (the old
            // permissive behavior). See this function's doc comment for why
            // this is safe and the right direction for a correctness-gating
            // hook.
            log::warn!(
                "F-40 fail-closed: require_footprint_if_fk_child: resolve_repo({}) failed ({e}) \
                 — widening footprint for table_token={table_token} anyway (cannot prove \
                 non-FK-child on discovery failure)",
                table_ref.repo
            );
            tx.require_footprint_for(table_token);
            return;
        }
    };
    let cache = repo.fk_reverse_cache();
    let repo_name = table_ref.repo.clone();
    let snapshot = match cache
        .get_or_build_snapshot(|| {
            // Fn is re-callable after a generation CAS loss.
            let repo_name = repo_name.clone();
            async move { crate::query::batch::build_reverse_fk_entries(resolver, &repo_name).await }
        })
        .await
    {
        Ok(snapshot) => snapshot,
        Err(e) => {
            // F-40: fail CLOSED — same rationale as the resolve_repo error path
            // above. A cache-build failure means we cannot prove the table is
            // NOT an FK child, so widen the footprint unconditionally rather
            // than silently skipping the requirement.
            log::warn!(
                "F-40 fail-closed: require_footprint_if_fk_child: reverse-FK scan failed for repo \
                 '{}' ({e}) — widening footprint for table_token={table_token} anyway (cannot prove \
                 non-FK-child on cache-build failure)",
                table_ref.repo
            );
            tx.require_footprint_for(table_token);
            return;
        }
    };
    #[cfg(test)]
    if let Some(hook) = TEST_CHILD_PRE_ROLE_DECISION_HOOK.get() {
        hook.fire().await;
    }
    if snapshot.is_fk_child(&table_ref.table) {
        tx.require_footprint_for(table_token);
    }
}

/// F-28 Step 5 (S3-C) — parent-side hook: decide the isolation level an
/// IMPLICIT batch tx should open at for a delete/update against
/// `table_ref`'s table.
///
/// Returns [`IsolationLevel::Serializable`](shamir_tx::IsolationLevel::Serializable)
/// iff `table_ref`'s table is flagged (via `RepoCore::fk_reverse_cache`)
/// as an FK parent with at least one non-`NoAction` action for the
/// operation kind `op` selects — `FkParentOpKind::Delete` consults
/// `FkSnapshot::is_parent_with_delete_action` (the `on_delete`
/// flag), `FkParentOpKind::Update` consults
/// `FkSnapshot::is_parent_with_update_action` (the `on_update`
/// flag). I.e. a RESTRICT/CASCADE/SET NULL fan-out is about to run against
/// it on that path. Upgrading to Serializable is what makes the fan-out's
/// child-table scans (`fk_restrict.rs`/`fk_actions.rs`/`fk_on_update.rs`)
/// record a real `TableScan` SSI predicate, closing the cross-transaction
/// TOCTOU race between "scan found no conflicting child row" and this tx's
/// eventual commit.
///
/// **F-40: fail-CLOSED on discovery failure.** When FK-role discovery ITSELF
/// fails — a `resolve_repo` error, or a `get_or_build_snapshot` cache-build
/// error — the hook returns `Serializable` (the MORE protective isolation),
/// not `Snapshot`. The old permissive fallback (return `Snapshot`, byte-
/// identical to a non-FK-parent table) was the wrong direction for a
/// correctness-gating mechanism: a discovery failure means we cannot prove
/// the table is NOT an FK parent with a non-`NoAction` action, so assume it
/// is and apply the stronger protection. This is safe for the same reason
/// `require_footprint_if_fk_child`'s fail-closed branch is safe (see that
/// function's doc): a `resolve_repo` failure here almost certainly recurs
/// for the actual delete/update this hook precedes, so the operation very
/// likely fails downstream regardless — the Serializable upgrade is a
/// no-practical-cost safety margin, not a source of new spurious aborts on
/// otherwise-healthy repos.
///
/// F-35: `op` was added because the cache used to carry only a single
/// `action` field (always `on_delete`), so the UPDATE arm — which needs the
/// `on_update` flag — silently never upgraded for an `on_delete = NoAction,
/// on_update = Restrict/Cascade/SetNull` FK. The two arms now ask the
/// cache the question matching their operation kind.
pub(crate) enum FkParentOpKind {
    Delete,
    Update,
}

pub(crate) async fn implicit_tx_isolation_for_fk_parent(
    resolver: &dyn BatchResolver,
    table_ref: &TableRef,
    op: FkParentOpKind,
) -> shamir_tx::IsolationLevel {
    let repo = match resolver.resolve_repo(&table_ref.repo).await {
        Ok(repo) => repo,
        Err(_e) => {
            // F-40: fail CLOSED — discovery failed, so we cannot prove the
            // table is NOT an FK parent with a non-`NoAction` action. Return
            // the MORE protective isolation rather than the old permissive
            // `Snapshot` fallback. See this function's doc comment.
            log::warn!(
                "F-40 fail-closed: implicit_tx_isolation_for_fk_parent: resolve_repo({}) failed \
                 ({_e}) — returning Serializable anyway (cannot prove non-FK-parent on discovery \
                 failure)",
                table_ref.repo
            );
            return shamir_tx::IsolationLevel::Serializable;
        }
    };
    let cache = repo.fk_reverse_cache();
    let repo_name = table_ref.repo.clone();
    let snapshot = match cache
        .get_or_build_snapshot(|| {
            // Fn is re-callable after a generation CAS loss.
            let repo_name = repo_name.clone();
            async move { crate::query::batch::build_reverse_fk_entries(resolver, &repo_name).await }
        })
        .await
    {
        Ok(snapshot) => snapshot,
        Err(_e) => {
            // F-40: fail CLOSED — same rationale as the resolve_repo error path
            // above. A cache-build failure means we cannot prove the table is
            // NOT an FK parent, so return the MORE protective isolation rather
            // than the old permissive `Snapshot` fallback.
            log::warn!(
                "F-40 fail-closed: implicit_tx_isolation_for_fk_parent: reverse-FK scan failed for \
                 repo '{}' — returning Serializable anyway (cannot prove non-FK-parent on \
                 cache-build failure)",
                table_ref.repo
            );
            return shamir_tx::IsolationLevel::Serializable;
        }
    };
    #[cfg(test)]
    if let Some(hook) = TEST_PARENT_PRE_ROLE_DECISION_HOOK.get() {
        hook.fire().await;
    }
    let is_fk_parent = match op {
        FkParentOpKind::Delete => snapshot.is_parent_with_delete_action(&table_ref.table),
        FkParentOpKind::Update => snapshot.is_parent_with_update_action(&table_ref.table),
    };
    if is_fk_parent {
        shamir_tx::IsolationLevel::Serializable
    } else {
        shamir_tx::IsolationLevel::Snapshot
    }
}

/// F-28 Step 5 (S3-C) — bounded retry budget for an implicit FK-relevant
/// delete/update that was opportunistically upgraded to Serializable.
///
/// Upgrading to Serializable means the implicit tx CAN now abort with
/// `CommitError::PhantomConflict`/`SsiConflict` (surfaced as the coded
/// `"tx_conflict"` — see `commit_implicit_batch_tx`) in cases
/// that used to always succeed under plain Snapshot (Snapshot never
/// aborts). A genuine, persistent write-write race SHOULD abort and reach
/// the caller — but an already-resolved race (the conflicting concurrent
/// writer committed first and is simply gone by the next attempt) should
/// not surface as a client-visible error for what is, from the caller's
/// perspective, a perfectly ordinary single delete/update. Re-running the
/// WHOLE attempt (re-plan the FK fan-out against the fresh snapshot, then
/// re-commit) resolves that case transparently.
///
/// This codebase has no pre-existing generic "retry on tx_conflict" wrapper
/// (searched `query_runner.rs` or a `db_execute.rs`-equivalent) to match, so
/// this is intentionally minimal and tightly scoped: a small fixed bound
/// (never unbounded), applied ONLY to the two call sites that perform this
/// specific opportunistic isolation upgrade (implicit DELETE/UPDATE against
/// an FK-flagged parent table). After the bound is exhausted the LAST
/// error is returned unchanged (never swallowed) — the caller sees the same
/// coded `tx_conflict` a non-retried commit would have produced.
const FK_SERIALIZABLE_RETRY_ATTEMPTS: u32 = 3;

/// Run `attempt` up to [`FK_SERIALIZABLE_RETRY_ATTEMPTS`] times, retrying
/// only on a coded `"tx_conflict"` `BatchError` (the SSI/phantom/wound-wait
/// abort family — see `commit_implicit_batch_tx`'s mapping).
/// Any other error, or the final attempt's error once the budget is
/// exhausted, is returned as-is — never swallowed.
///
/// `attempt` is re-invoked from scratch on each retry (a fresh closure call),
/// so the caller's body must be safe to re-run wholesale: re-resolve/re-plan
/// against a fresh implicit tx, not resume a half-finished one. Both call
/// sites below satisfy this — each `attempt` begins a brand-new implicit tx
/// internally.
pub(super) async fn retry_on_tx_conflict<F, Fut, T>(mut attempt: F) -> Result<T, BatchError>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<T, BatchError>>,
{
    let mut last_err = None;
    for _ in 0..FK_SERIALIZABLE_RETRY_ATTEMPTS {
        match attempt().await {
            Ok(v) => return Ok(v),
            Err(e) if e.code() == Some("tx_conflict") => {
                last_err = Some(e);
                continue;
            }
            Err(e) => return Err(e),
        }
    }
    // Budget exhausted — surface the last (coded) conflict unchanged.
    #[expect(
        clippy::expect_used,
        reason = "guard: loop budget guarantees a prior error"
    )]
    Err(last_err.expect("loop runs at least once, so an exhausted budget always has an error"))
}

// ---------------------------------------------------------------------------
// #2196 — implicit get-or-create race closure (insert on_conflict select /
// upsert `SetOp`).
// ---------------------------------------------------------------------------

/// #2196: retry budget for the implicit single-op get-or-create race closure.
///
/// A concurrent writer may commit the SAME unique target key between this
/// arm's snapshot and its commit; the commit pipeline's unconditional unique
/// re-validation then aborts with `CommitError::UniqueViolation` carrying the
/// exact violating key bytes. When that key is the op's own get-or-create
/// target key, the conflict is already RESOLVED on the committed snapshot
/// (the winning writer's row is committed and visible), so a full re-run of
/// the attempt — fresh implicit begin → fresh stage → fresh commit — finds
/// the committed row and returns it (insert `on_conflict select`) or merges
/// into it (upsert). At most [`UNIQUE_CONFLICT_RETRY_ATTEMPTS`] FULL
/// attempts total; after the budget is exhausted the last error is returned
/// unchanged, exactly as a non-retried commit would have surfaced it.
const UNIQUE_CONFLICT_RETRY_ATTEMPTS: u32 = 3;

/// #2196: derive the EXACT unique-index key bytes (byte-identical to what the
/// write path's `UniqueGuard`s record and what the commit pipeline's Phase
/// 2.6 prelock walk reports in `CommitError::UniqueViolation { key }`) for
/// THE unique index whose field-path set EXACTLY equals the get-or-create
/// target field set `fields` — and only that one.
///
/// Review fix (zero-trust pass on #2196): the previous draft derived keys
/// with `IndexManager::unique_keys_for` over a synthetic record carrying the
/// target fields, which ALSO returns the keys of every other unique index
/// whose paths are a strict SUBSET of the target (e.g. target composite
/// `a+b` and an unrelated unique index on `a` would both come back) — a
/// violation on such an unrelated index would have been wrongly retried.
/// The derivation is now exact:
///
/// 1. every target field name is resolved to its interned id through the
///    arm's read-only `Interner` snapshot (a miss is a derivation failure —
///    a unique index cannot exist over an un-interned name — and degrades to
///    an empty result, the fail-closed direction);
/// 2. the unique index matching the target is found by EXACT field-set
///    equality: `def.paths` (as a set of interned-id paths, all top-level
///    single-segment) must equal the target set AND have the same length —
///    subset indexes, superset indexes, and unrelated targets can never
///    match, so their keys are NEVER produced and NEVER retried;
/// 3. only the matched definition(s)' keys are derived, via the public pure
///    `shamir_index::base_index::index_keys::build_index_key_from_record(true,
///    def.name_interned, &view, &def.paths)` mapped to `irk.to_bytes()` — the
///    exact per-definition key derivation the index manager's write path
///    uses, over the same zero-copy `RecordView` lens
///    `insert_tx_many_bytes` uses, so the key bytes are byte-identical to the
///    committed-record key whenever the record's target values survive the
///    stage-time transforms unchanged.
///
/// No `IndexState` filter is applied: the write path records `UniqueGuard`s
/// for ALL registered unique indexes regardless of lifecycle state (see
/// `tx_insert`'s `unique_keys_for` loops), so a violation key can originate
/// from a `Building` index too — filtering `Ready` here would silently
/// disable the race closure in that window. Exact-set equality is the safety
/// property; state plays no role in key bytes.
///
/// Any derivation failure (unresolvable field name, encode error, malformed
/// lens, no derivable key for a matched definition) degrades to an EMPTY
/// result — the caller then simply
/// never retries and surfaces the raw `unique_violation`, the pre-#2196
/// behavior. `interner` is the arm's snapshot interner (read-only `get_ind`
/// probes — no interning, no quota, no overlay writes); `table` supplies the
/// `IndexManager` via the already-public `index_manager_ref()` accessor, so
/// no new visibility is exposed anywhere for this.
pub(super) async fn unique_target_keys_for_fields(
    table: &TableManager,
    interner: &Interner,
    fields: &[(String, QueryValue)],
) -> Vec<bytes::Bytes> {
    // Resolve the target field names to interned ids FIRST — this is the
    // exact-match key set; a miss is fail-closed (no retry).
    let target_paths: TSet<Vec<u64>> = fields
        .iter()
        .map(|(name, _)| {
            // #2196 review guard: only TOP-LEVEL, ONE-SEGMENT field names can
            // ever match a unique index through this helper. A nested target
            // path (e.g. `profile.email`) must NOT be flattened into
            // [`profile`, `email`] and matched against a composite unique
            // index over those segments — fail closed instead (no key, no
            // retry). Field names here come from the wire target / the key
            // document's top-level map keys, so a dotted name can only be a
            // caller bug; degrading to the empty set is the safe direction.
            if name.contains('.') {
                return Err(CodecError::Decode(format!(
                    "#2196 unique-target key derivation: nested target path '{name}' is not a \
                     top-level field"
                )));
            }
            interner
                .get_ind(name)
                .map(|key| vec![key.id()])
                .ok_or_else(|| {
                    CodecError::Decode(format!(
                        "#2196 unique-target key derivation: field name '{name}' not interned"
                    ))
                })
        })
        .collect::<Result<TSet<_>, CodecError>>()
        .unwrap_or_default();
    if target_paths.len() != fields.len() {
        // A duplicate or unresolvable target name — either way the exact
        // match is undecidable; fail closed (no retry).
        return Vec::new();
    }
    // Build the synthetic target-only record: the RecordRef payload the
    // matched definition's key is derived from. Duplicate target field names
    // are impossible here (the wire target is validated duplicate-free; the
    // SetOp key document is a map).
    let mut map: TMap<String, QueryValue> = new_map_wc(fields.len());
    for (name, value) in fields {
        map.insert(name.clone(), value.clone());
    }
    let synthetic = QueryValue::Map(map);
    let intern_fn = |name: &str| -> Result<InternerKey, CodecError> {
        // Read-only name resolution — same fail-closed semantics as above.
        interner.get_ind(name).ok_or_else(|| {
            CodecError::Decode(format!(
                "#2196 unique-target key derivation: field name '{name}' not interned"
            ))
        })
    };
    let bytes = match shamir_types::codecs::interned::query_value_to_storage_bytes(
        &synthetic, &intern_fn,
    ) {
        Ok(bytes) => bytes,
        Err(_) => return Vec::new(),
    };
    // Same lens the real write path guards its keys through
    // (`insert_tx_many_bytes`: `RecordView::new` over the staged bytes).
    let Ok(view) = shamir_types::record_view::RecordView::new(&bytes) else {
        return Vec::new();
    };
    // EXACT field-set equality against every registered unique definition —
    // the review fix. At most the definitions whose path set IS the target
    // contribute a key; subset/superset/unrelated indexes are excluded by
    // construction, so a violation on any other unique index of the table
    // (including one populated only by the SetOp VALUE document) can never
    // enter the retry set.
    let manager = table.index_manager_ref();
    let mut keys = Vec::new();
    for def in manager.iter_unique_indexes() {
        if def.paths.len() != target_paths.len() {
            continue;
        }
        // #2196 nested-path guard: retry qualification covers ONLY
        // top-level single-segment paths. A definition whose unique index
        // paths touch nested segments (e.g. `[a.b]`) is never qualified —
        // its path set cannot equal the single-segment target set anyway,
        // but the explicit guard keeps nested paths from ever being
        // flattened into the retry key derivation (fail closed: no key,
        // no retry).
        if def.paths.iter().any(|item| item.path.len() != 1) {
            continue;
        }
        let def_set: TSet<Vec<u64>> = def.paths.iter().map(|item| item.path.clone()).collect();
        if def_set != target_paths {
            continue;
        }
        // Only the exact target definition contributes a key, derived with
        // the same public pure helper the index manager's unique write path
        // uses (`build_index_key_from_record(true, ...)`) — no index storage
        // is read here, so no `unique_write_lock`/DDL-safe admission is
        // required (see the tripwire on `IndexManager::probe_unique_posting`).
        // No key derivable for this definition from the synthetic record
        // (absent field / no canonical identity) — fail closed: no key,
        // no retry.
        if let Some((irk, _canonical)) =
            shamir_index::base_index::index_keys::build_index_key_from_record(
                true,
                def.name_interned,
                &view,
                &def.paths,
            )
        {
            keys.push(irk.to_bytes());
        }
    }
    keys
}

/// #2196: the get-or-create target keys for an implicit INSERT with
/// `on_conflict { action: select }` — one exact target key per record that
/// carries ALL target fields as top-level fields. A record missing a target
/// field (or carrying it only nested) contributes nothing; such an op is
/// either rejected by stage-time validation or cannot lose the race through
/// the target index, so there is nothing to retry for it. An op without
/// `on_conflict` (or a future non-`Select` action) yields an empty set — the
/// retry helper then degenerates to the plain single-attempt behavior.
pub(super) async fn insert_on_conflict_target_keys(
    table: &TableManager,
    interner: &Interner,
    op: &InsertOp,
) -> Vec<bytes::Bytes> {
    let conflict: &InsertConflict = match &op.on_conflict {
        Some(conflict) => conflict,
        None => return Vec::new(),
    };
    if !matches!(conflict.action, ConflictAction::Select) {
        return Vec::new();
    }
    let mut keys = Vec::new();
    for record in &op.values {
        let QueryValue::Map(map) = record else {
            continue;
        };
        let mut fields = Vec::with_capacity(conflict.target.len());
        let mut complete = true;
        for name in &conflict.target {
            match map.get(name) {
                Some(value) => fields.push((name.clone(), value.clone())),
                None => {
                    complete = false;
                    // Missing target field — no target key derivable for
                    // this record; stop scanning its fields.
                    break;
                }
            }
        }
        if complete {
            keys.extend(unique_target_keys_for_fields(table, interner, &fields).await);
        }
    }
    keys
}

/// #2196: the get-or-create target keys for an implicit upsert (`SetOp`) —
/// derived from the TOP-LEVEL fields of the key document, which through
/// `unique_target_keys_for_fields`'s EXACT field-set match means: only a
/// unique index whose path set is EXACTLY the key document's field set can
/// contribute a retry key. The retry condition is therefore the unique
/// index covering the SetOp KEY, and nothing else — unique constraints
/// populated only by the SetOp VALUE document (or by a strict superset /
/// subset of the key fields) can NEVER enter the retry set, so their
/// violations surface unchanged. Values come from the key document itself:
/// when the key fields equal the target unique index's field set, the key
/// doc's values ARE the values the insert branch stores for those fields,
/// so the derived key is byte-identical to the violation key. If the stored
/// value diverges (stage-time transform rewriting a key field), the derived
/// key simply never matches and the violation surfaces unchanged — the same
/// fail-closed direction as `unique_target_keys_for_fields`. A non-map key
/// document (rejected at stage time anyway) yields an empty set.
pub(super) async fn set_target_keys(
    table: &TableManager,
    interner: &Interner,
    op: &SetOp,
) -> Vec<bytes::Bytes> {
    let QueryValue::Map(map) = &op.key else {
        return Vec::new();
    };
    let fields: Vec<(String, QueryValue)> = map
        .iter()
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect();
    unique_target_keys_for_fields(table, interner, &fields).await
}

/// #2196: run ONE implicit single-op write attempt up to
/// [`UNIQUE_CONFLICT_RETRY_ATTEMPTS`] times, retrying ONLY when the attempt
/// failed at COMMIT with a `CommitError::UniqueViolation` whose exact key
/// bytes are one of `target_keys` — i.e. the losing side of the get-or-create
/// race this op participates in (see the const's doc for why a full re-run
/// resolves it). Everything else surfaces unchanged:
///
/// - a unique violation on a DIFFERENT unique index (its key bytes carry a
///   different index-name prefix and can never be in `target_keys`),
/// - every non-unique commit error (phase conflicts, WAL, admission, ...),
/// - every STAGE-time error (validation, resolver, FK — the attempt body
///   reports those with `unique_key: None`).
///
/// An empty `target_keys` degenerates to a single un-wrapped attempt —
/// byte-identical behavior to the pre-#2196 straight-line arm (the common
/// case: a plain insert without `on_conflict`).
///
/// SCOPE — deliberately narrow, documented on the arms that call it:
///
/// 1. SINGLE-OP ONLY. Each implicit arm below is by construction a single
///    write op inside its own implicit batch tx ("everything is a
///    transaction", F4b), so a full re-run re-executes exactly one known
///    write op. A multi-op implicit batch is NOT re-run by this helper (the
///    begin/execute/commit split arms own their op lists; re-running a
///    multi-op batch here would double-apply siblings), and the runner
///    never routes one through it.
/// 2. EXPLICIT (interactive) TRANSACTIONS ARE NEVER RETRIED. The arms below
///    wrap only their `self.tx == None` implicit branches; the
///    `Some(tx)` branches — the client-owned interactive commit — keep the
///    untouched behavior: their commit reports `unique_violation` as today
///    and the CLIENT decides what to do. Re-running inside someone else's
///    tx would re-stage writes into a transaction the caller believes it
///    controls — forbidden by design.
/// 3. Each attempt is a FRESH closure call: a brand-new implicit tx
///    (`begin_implicit_batch_tx`), fresh staged writes, fresh receipt —
///    nothing from a failed attempt leaks (the aborted tx and its snapshot
///    guard drop = RAII abort, exactly as `run_implicit_batch_tx`'s error
///    path guarantees). The `wait` visibility preference and the request's
///    cancellation handle are re-read inside every attempt.
pub(in crate::query::batch) async fn retry_on_unique_violation<F, Fut, T>(
    target_keys: &[bytes::Bytes],
    mut attempt: F,
) -> Result<T, BatchError>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<T, (BatchError, Option<bytes::Bytes>)>>,
{
    if target_keys.is_empty() {
        // No get-or-create target to match — single attempt, error as-is.
        // (Exactly one attempt, so a failing attempt always carries the
        // error to return.)
        return match attempt().await {
            Ok(v) => Ok(v),
            Err((e, _key)) => Err(e),
        };
    }
    let mut last_err: Option<BatchError> = None;
    for _ in 0..UNIQUE_CONFLICT_RETRY_ATTEMPTS {
        match attempt().await {
            Ok(v) => return Ok(v),
            Err((e, key)) => match key {
                // Exact-byte match against the op's OWN target key(s) —
                // a different index's violation (or a non-unique failure,
                // key = None) is never retried.
                Some(k) if target_keys.contains(&k) => {
                    last_err = Some(e);
                    // Race with the committed owner — full re-run below.
                }
                _ => return Err(e),
            },
        }
    }
    // Budget exhausted — surface the last target-key violation unchanged.
    #[expect(
        clippy::expect_used,
        reason = "guard: loop budget guarantees a prior error"
    )]
    Err(last_err.expect("loop runs at least once, so an exhausted budget always has an error"))
}
