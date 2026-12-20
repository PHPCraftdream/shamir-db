//! Dictionary delivery cache (FK1-D §4): per-`(database, repo)` snapshots
//! delivered at authorization.
//!
//! [`DictionaryCache`] mirrors the `RepoDictionarySnapshot` list carried by
//! every `auth_ok` into lock-free per-repo [`FieldMap`]s. A fresh
//! authorization REPLACES each entry wholesale — there is no merge with a
//! stale cache; a new incarnation naturally discards the old map (both
//! directions die with the replaced `Arc<FieldMap>`).

use std::sync::Arc;

use shamir_collections::THasher;
use shamir_connect::common::wire::RepoDictionarySnapshot;

use crate::error::ClientError;
use crate::interner_cache::FieldMap;

/// One delivered snapshot for a single repo: its incarnation plus the
/// name↔id mirror (possibly empty and unpopulated for an incomplete
/// snapshot). Private to this file.
struct RepoEntry {
    incarnation: [u8; 16],
    map: Arc<FieldMap>,
}

/// Lock-free registry of dictionaries delivered at authorization, keyed
/// `(database, repo)`.
///
/// `None` lookups mean "no dictionary delivered for this repo" — the caller
/// must bootstrap that repo via op 60 (dump) before lowering.
pub struct DictionaryCache {
    entries: scc::HashMap<(String, String), RepoEntry, THasher>,
}

impl DictionaryCache {
    /// New empty cache.
    pub fn new() -> Self {
        DictionaryCache {
            entries: scc::HashMap::with_hasher(THasher::default()),
        }
    }

    /// Apply the snapshots delivered with one authorization (FK1-D §4).
    ///
    /// Per repo the whole snapshot is applied atomically: the [`FieldMap`]
    /// is built fully before the registry entry is replaced, so a reader
    /// either sees the previous dictionary or the complete new one. A fresh
    /// authorization supersedes any stale cache — replacement is
    /// unconditional, never merged.
    ///
    /// A snapshot with `complete = false` records the incarnation under an
    /// empty, NOT-populated map (the client bootstraps that repo via op 60
    /// later). An empty but complete dictionary (watermark 0, no entries)
    /// is populated-complete. A `complete = false` snapshot carrying
    /// entries is a protocol violation (the wire codec already forbids it
    /// server-side) and is refused with [`ClientError::Protocol`].
    pub fn apply_snapshots(&self, snapshots: &[RepoDictionarySnapshot]) -> Result<(), ClientError> {
        for snapshot in snapshots {
            if !snapshot.complete && !snapshot.entries.is_empty() {
                return Err(ClientError::Protocol(
                    "incomplete dictionary snapshot carries entries".into(),
                ));
            }
            let map = Arc::new(FieldMap::new());
            for (id, name) in &snapshot.entries {
                map.insert_entry(name, *id);
            }
            if snapshot.complete {
                map.set_complete_epoch(snapshot.watermark);
                map.set_observed_epoch(snapshot.watermark);
                map.mark_populated();
            }
            let key = self.key(&snapshot.database, &snapshot.repo);
            let entry = RepoEntry {
                incarnation: snapshot.incarnation,
                map,
            };
            // Unconditional replace (FK1-D §4): a fresh authorization
            // supersedes any stale cache. First delivery inserts; an
            // existing entry is swapped in place under its own key, so a
            // concurrent reader never observes a missing repo — it sees
            // either the previous dictionary or the complete new one.
            if let Err((_occupied_key, entry)) = self.entries.insert_sync(key.clone(), entry) {
                let _ = self
                    .entries
                    .update_sync(&key, move |_, slot: &mut RepoEntry| {
                        *slot = entry;
                    });
            }
        }
        Ok(())
    }

    /// The cached dictionary for `(database, repo)`: the delivered
    /// incarnation plus its name↔id mirror. `None` = no dictionary cached
    /// (the caller must dump via op 60 / touch before lowering).
    pub fn repo_dictionary(&self, database: &str, repo: &str) -> Option<([u8; 16], Arc<FieldMap>)> {
        self.entries.read_sync(&self.key(database, repo), |_, e| {
            (e.incarnation, Arc::clone(&e.map))
        })
    }

    /// The incarnation of the cached dictionary for `(database, repo)`.
    pub fn incarnation_of(&self, database: &str, repo: &str) -> Option<[u8; 16]> {
        self.entries
            .read_sync(&self.key(database, repo), |_, e| e.incarnation)
    }

    /// Record a dump/refresh receipt (control op 60, reply record 21
    /// kind 60) for `(database, repo)`: the delivered incarnation and its
    /// complete name↔id mirror replace any previous entry wholesale. This
    /// is how a cold client (no auth-delivered snapshot) learns the Inc it
    /// must fence subsequent touches and delta refreshes on (field-id-wire
    /// §B.2: the dump reply carries the Inc of the dumped snapshot).
    ///
    /// `entries` is the full merged mirror (including sparse entries above
    /// holes); `watermark` is the receipt's contiguous prefix `W`.
    pub fn record_dump(
        &self,
        database: &str,
        repo: &str,
        incarnation: [u8; 16],
        watermark: u64,
        entries: &[(u64, String)],
    ) {
        let map = Arc::new(FieldMap::new());
        for (id, name) in entries {
            map.insert_entry(name, *id);
        }
        map.set_complete_epoch(watermark);
        map.set_observed_epoch(watermark);
        map.mark_populated();
        let key = self.key(database, repo);
        let entry = RepoEntry { incarnation, map };
        if let Err((_occupied_key, entry)) = self.entries.insert_sync(key.clone(), entry) {
            let _ = self
                .entries
                .update_sync(&key, move |_, slot: &mut RepoEntry| {
                    *slot = entry;
                });
        }
    }

    /// Merge sparse op-61 touch mappings into the cached dictionary for
    /// `(database, repo)` without moving the completeness watermark: the
    /// mirror behind `Client::repo_scope` must see touched names immediately,
    /// or lowering would miss them until the next full dump. A no-op when no
    /// dictionary was recorded for the repo (touch is refused earlier then).
    pub fn merge_touch(
        &self,
        database: &str,
        repo: &str,
        entries: &[(u64, String)],
        observed_high: u64,
    ) {
        let key = self.key(database, repo);
        let _ = self
            .entries
            .update_sync(&key, move |_, slot: &mut RepoEntry| {
                for (id, name) in entries {
                    slot.map.insert_sparse_entry(name, *id);
                }
                slot.map.set_observed_epoch(observed_high);
            });
    }

    fn key(&self, database: &str, repo: &str) -> (String, String) {
        (database.to_string(), repo.to_string())
    }
}

impl Default for DictionaryCache {
    fn default() -> Self {
        DictionaryCache::new()
    }
}
