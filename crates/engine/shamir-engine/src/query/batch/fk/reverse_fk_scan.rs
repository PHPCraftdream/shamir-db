//! Query-layer home of the shared FK reverse-cache rebuild scan
//! (ENGINE-LAYERING R2d). The scan takes `&dyn BatchResolver` — a
//! query-layer trait — so it lives beside its resolver; the cache TYPES it
//! fills (`FkReverseCache`, `ReverseFkEntry`, `TaggedReverseFkEntry`) stay
//! in the table layer, and `crate::repo::fk_reverse_cache` re-exports this
//! fn so every historical `crate::repo::<...>::build_reverse_fk_entries`
//! path keeps resolving (instance -> query is the allowed direction).

use crate::query::batch::BatchResolver;
use shamir_query_types::TableRef;
use shamir_types::core::interner::InternerKey;

use crate::table::fk_reverse_cache::{ReverseFkEntry, TaggedReverseFkEntry};

/// Resolve one interner id to its local-catalog field name via the child
/// table's (repo-shared) interner. The FK cache is a LOCAL catalogue adapter:
/// `ReverseFkEntry` carries name strings that downstream FK code re-resolves
/// through the local interners — the ids themselves are never re-derived from
/// these strings on the wire. Fail closed on an unresolvable id: publishing a
/// half-decoded FK graph would silently drop dependents.
///
/// Shared O(tables) rebuild scan: for every table in `repo_name`, resolve it
/// and collect every FK it declares (ANY `on_delete` action, including
/// `NoAction` — the cache is a repo-wide snapshot both `fk_restrict.rs`'s
/// RESTRICT-only discovery and `fk_actions.rs`'s CASCADE/SET-NULL discovery
/// filter from, so it must carry every action, not just the ones one caller
/// happens to care about).
///
/// This is the exact scan `discover_restrict_refs`/`discover_action_refs`
/// used to run on every call before F-28 Step 4; now it runs at most once per
/// [`FkReverseCache`](crate::table::fk_reverse_cache::FkReverseCache) invalidation, via
/// [`FkReverseCache::get_or_build_by_parent`](crate::table::fk_reverse_cache::FkReverseCache::get_or_build_by_parent).
///
/// The walk only READS FK declarations, so it resolves through the unfenced
/// accessor ([`TableResolver::resolve_unfenced`](crate::table::TableResolver::resolve_unfenced)) and stays correct while a
/// rename is in doubt (a frozen source's declarations and data are stable).
pub async fn build_reverse_fk_entries(
    resolver: &dyn BatchResolver,
    repo_name: &str,
) -> shamir_storage::error::DbResult<Vec<TaggedReverseFkEntry>> {
    let repo = resolver.resolve_repo(repo_name).await?;
    let table_names = repo.list_table_names();
    let mut entries = Vec::new();

    for name in &table_names {
        let child_ref = TableRef::with_repo(repo_name, name);
        // F-55 (#881): a resolve failure on any single child table aborts
        // the WHOLE repo-wide scan instead of silently treating that table
        // as "declares no foreign keys". Swallowing the error here would
        // publish an incomplete FK graph via the caller's CAS, allowing a
        // subsequent parent UPDATE/DELETE to violate referential integrity
        // by never discovering the missed child as a dependent.
        // The walk only READS FK declarations, so it resolves through the
        // unfenced accessor and stays correct while a rename is in doubt (a
        // frozen source's declarations and data are stable).
        let child_table = resolver.resolve_unfenced(&child_ref).await?;
        let interner = child_table.interner().get().await.map_err(|e| {
            shamir_storage::error::DbError::Storage(format!(
                "reverse_fk_scan: interner for table '{name}': {e}"
            ))
        })?;

        for (field_path, fk) in child_table.collect_fk_refs() {
            // `IdPath` carries `FieldId` segments (no `join`): decode each
            // segment id to its local catalogue name best-effort. An
            // unresolved segment (a deliberate never-interned child id) is
            // NOT an error — see this function's doc: the entry must reach
            // the downstream RI scan/barrier, so keep it with the empty
            // marker instead of aborting the repo-wide rebuild.
            let mut child_segments = Vec::with_capacity(field_path.segments().len());
            let mut child_path_resolved = true;
            for seg in field_path.segments() {
                match interner.get_str(&InternerKey::new(seg.get())) {
                    Some(seg_name) => child_segments.push(seg_name.to_string()),
                    None => {
                        child_path_resolved = false;
                        break;
                    }
                }
            }
            let child_field = if child_path_resolved {
                child_segments.join(".")
            } else {
                String::new()
            };
            let parent_ref_field = interner
                .get_str(&InternerKey::new(fk.ref_field.get()))
                .map(|s| s.to_string())
                .unwrap_or_default();

            entries.push(TaggedReverseFkEntry {
                parent_table: fk.ref_table.clone(),
                entry: ReverseFkEntry {
                    child_table: name.clone(),
                    child_field,
                    parent_ref_field,
                    on_delete: fk.on_delete,
                    on_update: fk.on_update,
                },
            });
        }
    }

    Ok(entries)
}
