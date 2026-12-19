//! Authorization-time repo dictionary snapshots (field-id-dictionary-
//! delivery §1, §5; lane 2 / task #2333).
//!
//! At every authorization the session layer must attach, per AUTHORIZED
//! repo of the principal, the snapshot entry
//! `{database, repo, Inc, watermark, complete, entries}` in the lane-1
//! `RepoDictionarySnapshot` form. This module is the snapshot reader: it
//! enumerates the databases and repos the actor may read (the same
//! `Action::Read` on the repo Store resource the admin-interner dump path
//! authorizes), reads each live repo's admitted dictionary, applies the
//! response frame budget split (`complete=false`, entries omitted — never
//! truncate-and-claim completeness) and returns the lane-1 DTOs.
//!
//! Deliberately stateless: snapshots are computed fresh on every call, so
//! a repo granted to the principal mid-session is learned only at the
//! next authorization (or an explicit op-60 dump) — no server push.
//!
//! ACL semantics: an unauthorized repo is skipped SILENTLY — the reply
//! carries no dictionary for it and never reveals that it exists (owner
//! decision: only authorized repos are included). A repo read error is
//! logged and the repo omitted; the client bootstraps such a repo with
//! control op 60 exactly as a cold client does.

use std::sync::Arc;

use shamir_connect::common::wire::RepoDictionarySnapshot;
use shamir_db::access::{Action, Actor, ResourcePath};
use shamir_db::engine::db_instance::db_instance::DbInstance;
use shamir_db::ShamirDb;
use shamir_transport_tcp::MAX_FRAME_SIZE_DEFAULT;

/// Response frame budget the auth reply is bound by: the transport's
/// post-auth frame cap (spec §8 `MAX_FRAME_SIZE_DATA`). The snapshot set
/// of a single authorization must fit inside one `auth_ok` frame.
pub const AUTH_REPLY_FRAME_BUDGET_BYTES: usize = MAX_FRAME_SIZE_DEFAULT;

/// Fixed MessagePack overhead of one snapshot map outside its entry list
/// (map header, database/repo strings, Inc BIN16, watermark, complete
/// flag) — charged for every emitted snapshot, complete or not.
const SNAPSHOT_FIXED_OVERHEAD_BYTES: usize = 96;

/// Fixed MessagePack overhead charged when a repo overflows the budget
/// and is emitted as `complete=false, entries=[]` (the entry list itself
/// is empty).
const INCOMPLETE_FIXED_OVERHEAD_BYTES: usize = 32;

/// Estimated wire bytes of one `[F, name]` entry: array header plus the
/// shortest-possible uint encoding of `F` (1..=9) plus the str prefix and
/// UTF-8 payload. Conservative: never undercounts.
fn entry_wire_bytes(id: u64, name: &str) -> usize {
    let id_bytes = match id {
        0..=0x7f => 1,
        0x80..=0xff => 2,
        0x100..=0xffff => 3,
        0x1_0000..=0xffff_ffff => 5,
        _ => 9,
    };
    // fixarray header (1) + uint + str header (1) + payload
    1 + id_bytes + 1 + name.len()
}

/// Snapshot reader over one live `ShamirDb`. Stateless.
pub struct DictionarySnapshotService {
    db: Arc<ShamirDb>,
}

impl DictionarySnapshotService {
    /// Build a reader over the server's database handle.
    pub fn new(db: Arc<ShamirDb>) -> Self {
        Self { db }
    }

    /// Build the authorization-time dictionary snapshot set for `actor`.
    ///
    /// For every (database, repo) pair whose Store resource the actor may
    /// `Action::Read` (the admin-interner Read path), one snapshot is
    /// produced; entries are sorted by id ascending and the contiguous
    /// watermark `W` of the live incarnation `Inc` is reported. When a
    /// repo's full entry list does not fit in `frame_budget_bytes`
    /// (shared across the whole reply), the snapshot is emitted with
    /// `complete=false, entries=[]` — `Inc` and `W` stay accurate and the
    /// client bootstraps via control op 60. An empty dictionary is
    /// `complete=true, W=0, entries=[]`.
    pub async fn snapshots_for(
        &self,
        actor: &Actor,
        frame_budget_bytes: usize,
    ) -> Vec<RepoDictionarySnapshot> {
        let mut remaining = frame_budget_bytes;
        let mut out = Vec::new();
        for database in self.db.list_dbs() {
            let Some(db) = self.db.get_db(&database) else {
                continue;
            };
            for repo in db.list_repos() {
                // ACL: no existence leak — an unauthorized repo simply
                // produces no snapshot at all.
                if self
                    .db
                    .authorize_access(
                        actor,
                        &ResourcePath::store(database.clone(), repo.clone()),
                        Action::Read,
                    )
                    .await
                    .is_err()
                {
                    continue;
                }
                let Some(snapshot) = self.repo_snapshot(&db, &database, &repo).await else {
                    continue;
                };
                let entries_bytes: usize = snapshot
                    .entries
                    .iter()
                    .map(|(id, name)| entry_wire_bytes(*id, name))
                    .sum();
                if entries_bytes + INCOMPLETE_FIXED_OVERHEAD_BYTES > remaining {
                    // Never truncate-and-claim completeness: omit the
                    // entries, keep Inc and W accurate (delivery §1).
                    tracing::warn!(
                        database = %database,
                        repo = %repo,
                        "auth dictionary snapshot exceeded the reply frame budget; \
                         emitting complete=false (client will bootstrap via op 60)"
                    );
                    remaining = remaining.saturating_sub(INCOMPLETE_FIXED_OVERHEAD_BYTES);
                    out.push(RepoDictionarySnapshot {
                        database: database.clone(),
                        repo,
                        incarnation: snapshot.incarnation,
                        watermark: snapshot.watermark,
                        complete: false,
                        entries: Vec::new(),
                    });
                    continue;
                }
                remaining = remaining.saturating_sub(entries_bytes + SNAPSHOT_FIXED_OVERHEAD_BYTES);
                out.push(RepoDictionarySnapshot {
                    database: database.clone(),
                    repo,
                    incarnation: snapshot.incarnation,
                    watermark: snapshot.watermark,
                    complete: true,
                    entries: snapshot.entries,
                });
            }
        }
        out
    }

    /// Read one authorized repo's admitted dictionary at the current
    /// instant: admission-bound incarnation fence plus the full reverse
    /// snapshot (the same Read path as the admin-interner dump). Returns
    /// `None` when the repo vanished mid-enumeration or a read failed —
    /// the caller omits the repo (client falls back to op 60).
    async fn repo_snapshot(
        &self,
        db: &DbInstance,
        database: &str,
        repo: &str,
    ) -> Option<RepoDictionarySnapshot> {
        let repo_handle = db.get_repo(repo)?;
        let permit = repo_handle.write_domain().admit().await.ok()?;
        let fence = repo_handle
            .dictionary_incarnation_admitted(&permit)
            .await
            .ok()?;
        let mgr = repo_handle.repo_interner().await.ok()?;
        let interner = mgr.get().await.ok()?;
        let dictionary = interner.dictionary_snapshot(0).ok()?;
        drop(interner);
        let mut entries: Vec<(u64, String)> = dictionary
            .entries
            .into_iter()
            .map(|(key, name)| (key.id(), name.as_str().to_owned()))
            .collect();
        entries.sort_by_key(|(id, _)| *id);
        tracing::trace!(
            database = %database,
            repo = %repo,
            watermark = dictionary.watermark,
            entries = entries.len(),
            "auth dictionary snapshot read"
        );
        Some(RepoDictionarySnapshot {
            database: database.to_owned(),
            repo: repo.to_owned(),
            incarnation: fence.incarnation,
            watermark: dictionary.watermark,
            complete: true,
            entries,
        })
    }
}
