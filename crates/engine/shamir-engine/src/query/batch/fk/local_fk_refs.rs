//! Numeric FK-ref re-derivation from the child table's OWN schema (Finding 2
//! local-adapter seam).
//!
//! The repo-wide reverse-FK cache (`FkReverseCache` / `ReverseFkEntry`, a
//! table-layer DTO we must not reshape here) is a LOCAL catalogue adapter: it
//! carries name strings decoded through the ordinary `Interner` at rebuild
//! time. A schema descriptor may legitimately hold a *never-interned*
//! `FieldId` (an unpublished / not-yet-resolved child field); such an id has
//! no name, so the cached string for it is the empty marker `""`.
//!
//! Downstream FK execution therefore never consumes the cached strings as
//! data: the cache supplies only **membership** (which child table references
//! which parent, with which actions). The numeric child path and parent
//! `ref_field` id are re-derived HERE, straight from the resolved child
//! table's own `TableManager::collect_fk_refs()` — the schema-authoritative
//! source of `FieldId`s — so a never-interned child id still reaches the RI
//! scan / barrier instead of being rejected, and no numeric path is ever
//! stringified or re-parsed through names.

use shamir_query_types::admin::FkAction;

use crate::table::TableManager;

/// One FK declaration on `child_table` that targets a given parent table,
/// expressed purely in numeric, schema-authoritative ids.
pub(super) struct LocalFkRef {
    /// The child field path segments as raw `FieldId` values (schema ids,
    /// NOT interned-key guesses — these are the exact ids the schema
    /// descriptor carries, valid even if never interned).
    pub(super) child_path: Vec<u64>,
    /// The parent field the child references (`ref_field`), as a raw
    /// schema `FieldId` value.
    pub(super) parent_ref_field: u64,
    /// Declared `on_delete` action (mirrors the cache entry).
    pub(super) on_delete: FkAction,
    /// Declared `on_update` action (mirrors the cache entry).
    pub(super) on_update: FkAction,
}

/// Re-derive, from `child_table`'s own bound schema validators, every FK it
/// declares against `parent_table` (any action — callers filter).
///
/// Cheap: reads already-loaded validator bindings (the same call the
/// repo-wide cache scan uses, but scoped to ONE resolved table), so the
/// per-child-table re-derivation does not re-introduce the O(tables) fan-out
/// the cache exists to avoid.
pub(super) fn local_fk_refs_for(child_table: &TableManager, parent_table: &str) -> Vec<LocalFkRef> {
    child_table
        .collect_fk_refs()
        .into_iter()
        .filter(|(_, fk)| fk.ref_table == parent_table)
        .map(|(path, fk)| LocalFkRef {
            child_path: path.segments().iter().map(|seg| seg.get()).collect(),
            parent_ref_field: fk.ref_field.get(),
            on_delete: fk.on_delete,
            on_update: fk.on_update,
        })
        .collect()
}

/// CASCADE/SET-NULL-shaped projection of [`LocalFkRef`] used by the
/// delete-path cascade planner: the FULL numeric child path (never
/// truncated to its leading segment), the parent ref id, the action, and a
/// best-effort display label (from the reverse cache; may be empty for a
/// never-interned child field — never used as data).
pub(super) struct LocalActionRef {
    /// Full child field path segments as raw schema `FieldId` values — the
    /// probe key for the full `scalar_at(path)` match. Index fast-paths may
    /// use the leading segment ONLY when `child_path.len() == 1`; nested
    /// paths fall back to the full path scan, and nested-path writes fail
    /// closed (see `fk_actions::apply` / `fk_on_update::apply`).
    pub(super) child_path: Vec<u64>,
    /// Parent field the child references (schema id).
    pub(super) parent_ref_field: u64,
    /// Declared `on_delete` action (Cascade or SetNull).
    pub(super) on_delete: FkAction,
    /// Best-effort display label for the child field.
    pub(super) label: String,
}


/// Derive the CASCADE/SET-NULL refs `child_table` declares against
/// `parent_table`, mirroring `discover_action_refs`'s filter (including the
/// self-referential-CASCADE skip kept as defense-in-depth; see that
/// function's doc). `label` is the cache's best-effort child-field name.
pub(super) fn local_action_refs(
    child_table: &TableManager,
    parent_table: &str,
    label: &str,
) -> Vec<LocalActionRef> {
    let is_self_ref = child_table.name() == parent_table;
    local_fk_refs_for(child_table, parent_table)
        .into_iter()
        .filter(|l| {
            if !(l.on_delete == FkAction::Cascade || l.on_delete == FkAction::SetNull) {
                return false;
            }
            !(is_self_ref && l.on_delete == FkAction::Cascade)
        })
        .map(|l| LocalActionRef {
            child_path: l.child_path,
            parent_ref_field: l.parent_ref_field,
            on_delete: l.on_delete,
            label: label.to_string(),
        })
        .collect()
}
