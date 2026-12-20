//! Cache operations on [`Client`] — the async roundtrip glue between the
//! in-memory [`FieldMap`](crate::interner_cache::FieldMap) cache and the
//! server's dictionary control ops 60 (dump) / 61 (touch).
//!
//! These methods build their requests through the typed builder
//! (`shamir_query_builder::ddl::interner_*`), issue them via the existing
//! [`Client::execute`](crate::Client::execute) path, and consume the typed
//! reply record 21 (`DictionaryReceipt`) out of `QueryResult.records`
//! (field-id-wire §B, dictionary delivery design §§0–3). Any other reply
//! record kind or wrong receipt member is a typed [`ClientError::Protocol`]
//! naming record 21.
//!
//! Contract: a full dump replaces/refreshes the per-`(db, repo)` `FieldMap`
//! fenced on the dictionary incarnation `Inc` (an `Inc` change discards both
//! directions, §B.7); a delta refresh (op 60 with `since=W` + `Inc` fence)
//! refuses an incarnation mismatch, watermark regression or entries outside
//! the requested interval; a touch (op 61) pairs the minted ids with the
//! names the client SENT in exact request order (count mismatch refused) and
//! caches them sparsely without advancing the completeness watermark `W`.

use std::cell::Cell;
use std::collections::BTreeSet;
use std::sync::Arc;

use serde::Deserialize;
use shamir_collections::{TFxMap, TMap};
use shamir_query_builder::batch::{Batch, Handle};
use shamir_query_builder::ddl;
use shamir_query_types::admin::{DictionaryDumpReceipt, DictionaryReceipt};
#[cfg(test)]
use shamir_query_types::batch::{BatchOp, QueryEntry};
use shamir_query_types::batch::{BatchRequest, BatchResponse};
#[cfg(test)]
use shamir_query_types::filter::{Filter, FilterValue};
use shamir_query_types::read::{FieldId, OpSlot, QueryRecord, QueryResult, TypedReplyDto};
use shamir_query_types::write::DVal;
#[cfg(test)]
use shamir_query_types::write::{DeleteOp, UpdateOp};
use shamir_types::codecs::interned::record_view_deintern_with;
use shamir_types::record_view::{RecordValue, RecordView};
use shamir_types::types::value::{InnerValue, QueryValue};

use crate::error::{client_batch_error, ClientError};
use crate::Client;

#[cfg(test)]
#[path = "../tests/interner/ops_tests.rs"]
mod tests;

/// The reply row for ops 60/61 is the typed record 21
/// (`TypedReplyDto::DictionaryReceipt`). A reply of any other kind or a
/// wrong member is a typed protocol error naming the expected record 21 and
/// what arrived.
fn decode_dictionary_receipt(
    resp: &BatchResponse,
    slot: OpSlot,
    ctx: &str,
) -> Result<DictionaryReceipt, ClientError> {
    let label = format!("op slot {}", slot.0);
    let result = resp
        .results
        .get(&slot)
        .ok_or_else(|| ClientError::Protocol(format!("{ctx}: missing result for {label}")))?;
    let [record] = result.records.as_slice() else {
        return Err(ClientError::Protocol(format!(
            "{ctx}: expected reply record 21 (DictionaryReceipt), got no records at {label}"
        )));
    };
    let QueryRecord::TypedReply(reply) = record else {
        return Err(ClientError::Protocol(format!(
            "{ctx}: expected reply record 21 (DictionaryReceipt) at {label}, got record kind {}",
            record_kind_name(record)
        )));
    };
    match reply.as_ref() {
        TypedReplyDto::DictionaryReceipt(receipt) => Ok(receipt.clone()),
        other => Err(ClientError::Protocol(format!(
            "{ctx}: expected reply record 21 (DictionaryReceipt) at {label}, got typed reply {}",
            typed_reply_tag(other)
        ))),
    }
}

/// Name the non-dictionary [`QueryRecord`] variant that arrived in a
/// dictionary reply slot (the error must say WHAT showed up, not only that
/// it was "a different kind").
fn record_kind_name(record: &QueryRecord) -> &'static str {
    match record {
        QueryRecord::Direct(_) => "Direct (projected row)",
        QueryRecord::Inserted(_) => "Inserted (write-result row)",
        QueryRecord::IdBytes(_) => "IdBytes (id-keyed row bytes)",
        QueryRecord::TypedReply(_) => "TypedReply",
        QueryRecord::Full(..) => "Full (numeric tag-22 row)",
        QueryRecord::Projection(..) => "Projection (numeric projection row)",
        QueryRecord::Result(..) => "Result (numeric non-map row)",
    }
}

/// Name the non-dictionary [`TypedReplyDto`] tag that arrived in a
/// dictionary reply slot.
fn typed_reply_tag(reply: &TypedReplyDto) -> &'static str {
    match reply {
        TypedReplyDto::ExportStartReceipt(_) => "ExportStartReceipt",
        TypedReplyDto::ExportStatusReceipt(_) => "ExportStatusReceipt",
        TypedReplyDto::ExportCancelReceipt(_) => "ExportCancelReceipt",
        TypedReplyDto::ChangesSinceResponse(_) => "ChangesSinceResponse",
        TypedReplyDto::SchemaMigrationApplyResult(_) => "SchemaMigrationApplyResult",
        TypedReplyDto::SchemaMigrationPlanResult(_) => "SchemaMigrationPlanResult",
        TypedReplyDto::SchemaMigrationStatusResult(_) => "SchemaMigrationStatusResult",
        TypedReplyDto::ListSubscriptions(_) => "ListSubscriptions",
        TypedReplyDto::ListPublications(_) => "ListPublications",
        TypedReplyDto::ListIndexes(_) => "ListIndexes",
        TypedReplyDto::RepoReceipt(_) => "RepoReceipt",
        TypedReplyDto::AccessTree(_) => "AccessTree",
        TypedReplyDto::AccessAck(_) => "AccessAck",
        TypedReplyDto::FunctionValidatorReceipt(_) => "FunctionValidatorReceipt",
        TypedReplyDto::SchemaReceipt(_) => "SchemaReceipt",
        TypedReplyDto::BufferConfig(_) => "BufferConfig",
        TypedReplyDto::SeedRepositoryStatusLive(_) => "SeedRepositoryStatusLive",
        TypedReplyDto::DescribeTable(_) => "DescribeTable",
        TypedReplyDto::ListDirectory(_) => "ListDirectory",
        TypedReplyDto::DictionaryReceipt(_) => "DictionaryReceipt",
        TypedReplyDto::BackupReceipt(_) => "BackupReceipt",
    }
}

/// Validate that merging `entries` into `fm` keeps the name↔id mapping a
/// BIJECTION before anything is applied. Two failures are typed protocol
/// errors naming both sides: a name already bound to a different id, or an
/// id already bound to a different name — checked against the cache AND
/// within the batch itself so a conflicting batch is refused whole (merge
/// is atomic: validate the whole batch first, then apply).
fn validate_bijection(
    fm: &crate::interner_cache::FieldMap,
    entries: &[(u64, String)],
) -> Result<(), ClientError> {
    let mut batch_name: TFxMap<&str, u64> = TFxMap::default();
    let mut batch_id: TFxMap<u64, &str> = TFxMap::default();
    for (id, name) in entries {
        let bound_to_name = fm
            .id_of(name)
            .or_else(|| batch_name.get(name.as_str()).copied());
        if let Some(bound) = bound_to_name {
            if bound != *id {
                return Err(ClientError::Protocol(format!(
                    "interner: name {name:?} is already bound to id {bound}; reply binds it to id {id}"
                )));
            }
        }
        if let Some(bound) = fm.name_of(*id) {
            if bound != *name {
                return Err(ClientError::Protocol(format!(
                    "interner: id {id} is already bound to name {bound:?}; reply binds it to name {name:?}"
                )));
            }
        } else if let Some(bound) = batch_id.get(id) {
            if *bound != name.as_str() {
                return Err(ClientError::Protocol(format!(
                    "interner: id {id} is bound to name {bound:?} and to name {name:?} in one reply"
                )));
            }
        }
        batch_name.insert(name.as_str(), *id);
        batch_id.insert(*id, name.as_str());
    }
    Ok(())
}

/// Expect a kind-60 dump receipt; anything else is a typed protocol error
/// naming the expected kind and what arrived.
fn expect_dump_receipt(
    receipt: DictionaryReceipt,
    ctx: &str,
) -> Result<DictionaryDumpReceipt, ClientError> {
    match receipt {
        DictionaryReceipt::Dump(dump) => Ok(dump),
        DictionaryReceipt::Touch(_) => Err(ClientError::Protocol(format!(
            "{ctx}: expected reply record 21 kind 60 (Dump), got kind 61 (Touch)"
        ))),
    }
}

/// Apply a dump receipt to the per-`(db, repo)` [`FieldMap`]
/// (field-id-wire §B.2–§B.3): validate the requested interval and its
/// coverage up to `W`, merge, advance the completeness watermark `W` to the
/// receipt's value.
///
/// For a delta refresh (`since` requested) the reply must not regress below
/// the requested base and every entry must lie inside the requested
/// interval; sparse entries above a hole never lower `W` (a monotonic
/// CAS-max in `set_complete_epoch`). The delivered ids must cover every id
/// in `(since, W]` (or `(0, W]` for a full dump): a reply claiming a
/// watermark beyond its delivered entries is refused whole before any merge.
fn apply_dump_to_field_map(
    fm: &crate::interner_cache::FieldMap,
    receipt: &DictionaryDumpReceipt,
    since: Option<u64>,
) -> Result<(), ClientError> {
    if let Some(since) = since {
        if receipt.watermark < since {
            return Err(ClientError::Protocol(format!(
                "interner refresh: reply watermark {} regressed below the requested since {since}",
                receipt.watermark
            )));
        }
        for (id, _) in &receipt.entries {
            if *id <= since {
                return Err(ClientError::Protocol(format!(
                    "interner refresh: entry id {id} outside the requested interval (must exceed since {since})"
                )));
            }
        }
    }
    validate_bijection(fm, &receipt.entries)?;
    validate_interval_coverage(since.unwrap_or(0), receipt.watermark, &receipt.entries)?;
    for (id, name) in &receipt.entries {
        fm.insert_entry(name, *id);
    }
    fm.set_complete_epoch(receipt.watermark);
    Ok(())
}

/// §B.3 interval coverage: a dump/refresh claiming completeness watermark `W`
/// must deliver every id in `(base, W]` — `base` is the requested `since` for
/// a delta refresh and 0 for a full dump. Sparse entries above `W` (above a
/// hole) are legal and do not advance `W`; any hole at or below `W` is
/// refused before the merge so completeness never runs ahead of the
/// delivered dictionary.
fn validate_interval_coverage(
    base: u64,
    watermark: u64,
    entries: &[(u64, String)],
) -> Result<(), ClientError> {
    let span = watermark.saturating_sub(base);
    if span == 0 {
        return Ok(());
    }
    let mut covered: BTreeSet<u64> = BTreeSet::new();
    for (id, _) in entries {
        if *id > base && *id <= watermark {
            covered.insert(*id);
        }
    }
    if covered.len() as u64 == span {
        return Ok(());
    }
    // Bounded scan: each visited id is either covered (at most
    // `entries.len()` distinct ids) or missing (at most 3 collected), so a
    // refusal never iterates across a claimed future watermark.
    let mut missing = Vec::new();
    for cursor in (base + 1)..=watermark {
        if missing.len() == 3 {
            break;
        }
        if !covered.contains(&cursor) {
            missing.push(cursor);
        }
    }
    Err(ClientError::Protocol(format!(
        "interner dump: reply ids do not cover the interval ({base}, watermark {watermark}]: missing ids {missing:?}"
    )))
}

/// Apply a validated op-61 touch reply to both caches under the cached
/// dictionary entry's incarnation fence (§B.7): the delivered-dictionary
/// mirror and the registry [`FieldMap`](crate::interner_cache::FieldMap) are
/// updated in the same atomic entry step, so a replacement (dump, refresh or
/// fresh authorization with a new Inc) that raced the roundtrip is never
/// populated by the stale reply. On a moved fence nothing is cached and the
/// touch is refused.
fn apply_touched_pairs(
    fm: &crate::interner_cache::FieldMap,
    dictionary_cache: &crate::interner_cache::DictionaryCache,
    db: &str,
    repo: &str,
    fence: [u8; 16],
    pairs: &[(u64, String)],
    observed_high: u64,
) -> Result<(), ClientError> {
    if dictionary_cache.merge_touch(db, repo, fence, pairs, observed_high, fm) {
        return Ok(());
    }
    Err(ClientError::Protocol(format!(
        "interner_touch: cached dictionary incarnation moved off fence {fence:?} during the touch; reply not cached"
    )))
}

impl Client {
    /// Reference the interner cache registry (e.g. for builder planning).
    pub fn interner_cache(&self) -> &Arc<crate::interner_cache::InternerCacheRegistry> {
        &self.interner_cache
    }

    /// Pull the FULL current `(name, id)` dictionary for `(db, repo)` into the
    /// cache. Guards the first call with the per-`FieldMap` `OnceCell` so that
    /// concurrent first-callers share one dump roundtrip (stampede guard).
    /// Subsequent calls re-dump unconditionally (use [`refresh_repo`] for the
    /// delta path).
    pub async fn dump_repo(&self, db: &str, repo: &str) -> Result<(), ClientError> {
        let fm = self.interner_cache().get_or_create(db, repo);

        // The OnceCell coalesces concurrent initial dumps; later callers run
        // this operation unconditionally, as required by dump_repo's contract.
        fm.ensure_populated(|| {
            let fm = Arc::clone(&fm);
            let db = db.to_string();
            let repo = repo.to_string();
            async move {
                let fm = fm.clone();
                let mut batch = Batch::new();
                let handle: Handle = batch.op("_ic_dump", ddl::interner_dump().repo(&repo));
                let slot = OpSlot(handle.slot());
                let req = batch.try_build().map_err(client_batch_error)?;
                let resp = self.execute(&db, req).await?;
                let dump = expect_dump_receipt(
                    decode_dictionary_receipt(&resp, slot, "interner_dump")?,
                    "interner_dump",
                )?;
                // §B.7: a dictionary-incarnation change discards both
                // directions (and the watermark) before the fresh merge;
                // the clear, the merge and the entry replacement run in one
                // atomic entry step so a concurrent fenced touch can neither
                // observe the cleared map nor populate the replaced entry.
                // Recording the delivered Inc also fences later touches and
                // delta refreshes on it (§B.2: the dump reply carries the
                // Inc of the dumped snapshot).
                self.dictionary_cache().record_dump(
                    &db,
                    &repo,
                    dump.incarnation,
                    dump.watermark,
                    &fm,
                    |legacy, incarnation_changed| {
                        if incarnation_changed {
                            legacy.clear();
                        }
                        apply_dump_to_field_map(legacy, &dump, None)
                    },
                )?;
                Ok(())
            }
        })
        .await?;
        Ok(())
    }

    /// Delta refresh (§B.3): pull only entries with id > the cache's
    /// completeness watermark `W`, fenced on the cached dictionary
    /// incarnation `Inc`. The reply must carry the exact requested fence;
    /// a mismatch, watermark regression or entry outside the requested
    /// interval is refused before any merge. Without a known Inc the
    /// refresh falls back to a full dump (§B.2).
    pub async fn refresh_repo(&self, db: &str, repo: &str) -> Result<(), ClientError> {
        let fm = self.interner_cache().get_or_create(db, repo);
        let fence = self.dictionary_cache().incarnation_of(db, repo);
        let mut op = ddl::interner_dump().repo(repo);
        if let Some(inc) = fence {
            op = op.since(fm.epoch()).incarnation(inc);
        }
        let since = fence.map(|_| fm.epoch());
        let mut batch = Batch::new();
        let handle: Handle = batch.op("_ic_refresh", op);
        let slot = OpSlot(handle.slot());
        let resp = self
            .execute(db, batch.try_build().map_err(client_batch_error)?)
            .await?;
        let dump = expect_dump_receipt(
            decode_dictionary_receipt(&resp, slot, "interner_refresh")?,
            "interner_refresh",
        )?;
        if let Some(inc) = fence {
            if dump.incarnation != inc {
                return Err(ClientError::Protocol(format!(
                    "interner refresh: reply incarnation {:?} does not match the requested fence {inc:?}",
                    dump.incarnation
                )));
            }
        }
        self.dictionary_cache().record_dump(
            db,
            repo,
            dump.incarnation,
            dump.watermark,
            &fm,
            |legacy, incarnation_changed| {
                if incarnation_changed {
                    return Err(ClientError::Protocol(format!(
                        "interner refresh: cached dictionary incarnation moved off the reply fence {:?} during the refresh; reply not cached",
                        dump.incarnation
                    )));
                }
                apply_dump_to_field_map(legacy, &dump, since)
            },
        )
    }

    /// Register `names` against the server's interner for `(db, repo)` and
    /// return mappings in input order (op 61, reply record 21 kind 61,
    /// §B.4). The request is fenced on the cached dictionary incarnation —
    /// with no known Inc the caller must dump via op 60 first. The reply
    /// carries ids in EXACT request order: they are paired with the names
    /// the client SENT, and a count mismatch or Inc mismatch is refused.
    /// Sparse mappings are cached without advancing the completeness
    /// watermark.
    ///
    /// Idempotent: the server returns the existing id for a name already
    /// interned, so re-touching is a cache-confirming no-op.
    pub async fn touch_fields(
        &self,
        db: &str,
        repo: &str,
        names: &[&str],
    ) -> Result<Vec<(String, u64)>, ClientError> {
        let fm = self.interner_cache().get_or_create(db, repo);
        let Some(fence) = self.dictionary_cache().incarnation_of(db, repo) else {
            return Err(ClientError::Protocol(format!(
                "interner_touch: no dictionary incarnation known for (db={db}, repo={repo}); dump via op 60 first"
            )));
        };
        // Filter to unknown names — skip the roundtrip entirely if everything
        // is already cached.
        let unknown: Vec<String> = fm.missing_names(names.iter().copied());
        if unknown.is_empty() {
            // Everything already cached; return the resolved mappings.
            return Ok(names
                .iter()
                .filter_map(|n| fm.id_of(n).map(|id| (n.to_string(), id)))
                .collect());
        }
        let mut batch = Batch::new();
        let handle: Handle = batch.op(
            "_ic_touch",
            ddl::interner_touch(unknown.iter().cloned())
                .repo(repo)
                .incarnation(fence),
        );
        let slot = OpSlot(handle.slot());
        let resp = self
            .execute(db, batch.try_build().map_err(client_batch_error)?)
            .await?;
        let receipt = decode_dictionary_receipt(&resp, slot, "interner_touch")?;
        let DictionaryReceipt::Touch(touch) = receipt else {
            return Err(ClientError::Protocol(
                "interner_touch: expected reply record 21 kind 61 (Touch), got kind 60 (Dump)"
                    .into(),
            ));
        };
        if touch.incarnation != fence {
            return Err(ClientError::Protocol(format!(
                "interner_touch: reply incarnation {:?} does not match the request fence {fence:?}",
                touch.incarnation
            )));
        }
        // Pair the minted ids with the names the client SENT, in exact
        // request order (§B.4); refuse any count mismatch.
        if touch.ids.len() != unknown.len() {
            return Err(ClientError::Protocol(format!(
                "interner_touch: reply carries {} ids for {} requested names",
                touch.ids.len(),
                unknown.len()
            )));
        }
        // Validate the whole reply keeps the mapping a bijection before
        // anything is cached (atomic merge: validate first, apply after).
        let pairs: Vec<(u64, String)> = unknown
            .iter()
            .zip(&touch.ids)
            .map(|(name, id)| (*id, name.clone()))
            .collect();
        validate_bijection(&fm, &pairs)?;
        // Cache all received pairs without moving the completeness
        // watermark, under the cached dictionary entry's incarnation fence:
        // the mirror (`repo_scope`) and the registry `FieldMap` move in one
        // atomic step so a replaced entry is never populated (§B.7).
        apply_touched_pairs(
            &fm,
            self.dictionary_cache(),
            db,
            repo,
            fence,
            &pairs,
            touch.observed_high,
        )?;
        // Return the full input set's resolved mappings (touches + already-known).
        Ok(names
            .iter()
            .filter_map(|n| fm.id_of(n).map(|id| (n.to_string(), id)))
            .collect())
    }

    /// Resolve a field name to its interner id from the cache. `None` if the
    /// name is not yet cached (call [`dump_repo`] / [`touch_fields`] first).
    ///
    /// §9.4 guard: `name` is an opaque STRING. `"42"` resolves to the field
    /// whose name is "42"; it is NEVER parsed to the integer 42. Ids come only
    /// from server responses inserted via [`FieldMap::insert_entry`].
    pub fn resolve_field(&self, db: &str, repo: &str, name: &str) -> Option<u64> {
        self.interner_cache().get_or_create(db, repo).id_of(name)
    }

    /// Build a builder-side [`RepoDictionaryScope`] for `(db, repo)` from
    /// the cache (FK1-D §4). `None` when no dictionary was delivered for
    /// the repo — the caller must dump via op 60 first (never lower against
    /// an empty scope). The touch hook for op 61 is
    /// [`Client::touch_fields`](Self::touch_fields); the builder-side
    /// one-shot retry is `lower_with_touch_retry`.
    pub fn repo_scope(
        &self,
        db: &str,
        repo: &str,
    ) -> Option<shamir_query_builder::RepoDictionaryScope> {
        let (incarnation, map) = self.dictionary_cache().repo_dictionary(db, repo)?;
        // The wire codec forbids zero ids; filter defensively so the
        // bijection-building `from_entries` can never fail here.
        let entries: Vec<(u64, String)> = map
            .entries()
            .into_iter()
            .filter(|(id, _)| *id != 0)
            .collect();
        shamir_query_builder::RepoDictionaryScope::from_entries(repo, incarnation, &entries).ok()
    }

    /// Reverse lookup: interner id → field name, from the cache.
    pub fn field_name(&self, db: &str, repo: &str, id: u64) -> Option<String> {
        self.interner_cache().get_or_create(db, repo).name_of(id)
    }

    /// Explicit pre-touch write entry (Stage 5 mode a / S-client).
    ///
    /// Walks `batch`'s insert / set(upsert) / update records, collects the
    /// field names appearing as map keys (grouped by the repo named on each
    /// op's table-ref), calls [`touch_fields`] on the unknown ones (warming
    /// the cache so the subsequent write finds them already interned on the
    /// server), then:
    ///
    /// * **v2 server** (`server_query_version >= 2`): encodes each fully-literal
    ///   (no `$fn`) INSERT record via [`query_value_to_storage_bytes`] into
    ///   `InsertOp.records_idmsgpack`; the original string-keyed values are
    ///   REMOVED from `values` (so they are not double-sent). Records containing
    ///   a `$fn` marker stay on `values` unchanged. The server returns
    ///   id-keyed rows (there is no encoding knob any more); the client
    ///   de-interns them
    ///   transparently before returning (public API stays name-keyed). §9.4: key
    ///   interning goes through `FieldMap::id_of(name)` — `"42"` resolves to the
    ///   id the server assigned to the FIELD named "42", never the integer 42.
    ///
    /// * **v1 server** (`server_query_version < 2`) or `$fn` records: the records
    ///   stay on `values` UNCHANGED (today's behaviour). No id-keyed encoding.
    ///
    /// # Encoding
    /// The server always returns id-keyed rows; `deintern_response`
    /// translates them transparently, so all rows come back as name-keyed
    /// `QueryValue` to callers.
    pub async fn execute_with_touch(
        &self,
        db: &str,
        batch: BatchRequest,
    ) -> Result<BatchResponse, ClientError> {
        // Track source repos per assigned op slot; row decoding must not
        // probe peers. Field plans are lowered by the builder against its
        // pinned dictionary (records travel as id-keyed storage bytes in
        // `InsertOp.records_idmsgpack`), so there are no spellings left to
        // pre-touch here — explicit pre-registration stays available via
        // [`Client::touch_fields`].
        let mut result_repos: TFxMap<u64, String> = TFxMap::default();
        for (slot, entry) in &batch.queries {
            if let Some(table) = entry.op.table_ref() {
                result_repos.insert(slot.0, table.repo.clone());
            }
        }

        // FK1: there is no result-encoding knob any more — the server
        // always returns id-keyed rows and `deintern_response` de-interns
        // them transparently against the per-slot repo dictionary.

        // Track source repos per slot; row decoding must not probe peers.
        let response = self.execute(db, batch).await?;

        // De-intern using the dictionary associated with each result alias.
        deintern_response(self, db, response, &result_repos).await
    }
}

/// Finding 1.4: returns `true` if the batch carries any cross-query reference
/// that requires the server's INTERMEDIATE results to stay name-keyed — namely
/// a `$query` / `$param` [`FilterValue`] anywhere in a Read/Update/Delete
/// filter, or a sub-batch op (whose `bind` map and inner queries can carry
/// refs). Such batches used to skip the (now removed) id-encoding request; the
/// (`QueryRecord::IdBytes`) intermediates are opaque to path resolution.
///
/// Mirrors the TS client's `batchHasRefs`.
#[cfg(test)]
pub(crate) fn batch_has_refs(batch: &BatchRequest) -> bool {
    batch.queries.values().any(query_entry_has_refs)
}

/// `true` if a single [`QueryEntry`] carries a `$query`/`$param` ref —
/// either in its op (RV-CLIENT-5212ED16) or in its `when` guard, which is
/// evaluated against an empty synthetic record and can legally hold a
/// `$query` ref to an earlier alias's result. A ref-bearing guard resolves
/// missing data if that result was encoded as opaque IdBytes.
#[cfg(test)]
fn query_entry_has_refs(entry: &QueryEntry) -> bool {
    entry.when.as_ref().is_some_and(filter_has_refs) || op_has_refs(&entry.op)
}

/// `true` if a single [`BatchOp`] carries a `$query`/`$param` ref or a
/// sub-batch. Recurses into nested sub-batches.
#[cfg(test)]
fn op_has_refs(op: &BatchOp) -> bool {
    match op {
        BatchOp::Read(q) => q.r#where.as_ref().is_some_and(filter_has_refs),
        BatchOp::Update(UpdateOp { where_clause, .. }) => {
            where_clause.as_ref().is_some_and(filter_has_refs)
        }
        BatchOp::Delete(DeleteOp { where_clause, .. }) => filter_has_refs(where_clause),
        // A sub-batch always depends on server-side name-keyed intermediates
        // (its `bind` map + inner queries reference the outer scope), so treat
        // any sub-batch as ref-bearing unconditionally.
        BatchOp::Batch(_) => true,
        // A ForEach loop is data-dependent like a sub-batch: its `over`
        // expression can be a `$query` ref to an earlier alias (RV-CLIENT-
        // 5212ED16) and its body executes K times against name-keyed values.
        BatchOp::ForEach(fe) => {
            fv_has_refs(&fe.over) || fe.batch.queries.values().any(query_entry_has_refs)
        }
        _ => false,
    }
}

/// `true` if a filter tree contains a `$query`/`$param` [`FilterValue`].
#[cfg(test)]
fn filter_has_refs(f: &Filter) -> bool {
    match f {
        Filter::Eq { value, .. }
        | Filter::Ne { value, .. }
        | Filter::Gt { value, .. }
        | Filter::Gte { value, .. }
        | Filter::Lt { value, .. }
        | Filter::Lte { value, .. }
        | Filter::Contains { value, .. }
        | Filter::FieldEq { value, .. } => fv_has_refs(value),
        Filter::In { values, .. }
        | Filter::NotIn { values, .. }
        | Filter::ContainsAny { values, .. }
        | Filter::ContainsAll { values, .. } => values.iter().any(fv_has_refs),
        Filter::Between { from, to, .. } => fv_has_refs(from) || fv_has_refs(to),
        Filter::And { filters } | Filter::Or { filters } => filters.iter().any(filter_has_refs),
        Filter::Not { filter } => filter_has_refs(filter),
        Filter::Computed {
            expr_args, value, ..
        } => {
            fv_has_refs(value)
                || expr_args
                    .as_ref()
                    .is_some_and(|args| args.iter().any(fv_has_refs))
        }
        // Value-vs-value comparison (RV-CLIENT-236DAD0A): both operands are
        // independently resolved via `$query`/`$param`/`$fn`/literal — the
        // ONLY comparison shape meaningful inside a `when` guard. Either
        // operand can carry a ref to an earlier alias's result.
        Filter::ValueCompare { left, right, .. } => fv_has_refs(left) || fv_has_refs(right),
        // Pattern / null / existence / index-accel operators carry no
        // FilterValue positions that can hold a $query / $param ref.
        _ => false,
    }
}

/// `true` if a [`FilterValue`] is (or recursively contains) a `$query` /
/// `$param` reference.
///
/// Recurses into `$fn`/`$expr`/`$cond` argument positions (found in @fl
/// review of task #497): `execute_with_touch` is a public API accepting an
/// arbitrary caller-built `BatchRequest` — `FilterValue::query_ref()` +
/// `FnCall::complex()`/`FilterExpr::new()`/`Cond::new()` are all public
/// builder constructors, so a caller can legally construct a
/// `$fn`/`$expr`/`$cond`-wrapped `$query`/`$param` ref. A flat (non-
/// recursing) check would silently reintroduce the finding-1.4 bug for that
/// shape. Mirrors the TS client's `hasQueryRef`, which recurses into every
/// nested object.
#[cfg(test)]
fn fv_has_refs(fv: &FilterValue) -> bool {
    match fv {
        FilterValue::QueryRef { .. } | FilterValue::Param { .. } => true,
        FilterValue::Array(items) => items.iter().any(fv_has_refs),
        FilterValue::FnCall { call } => call.args().iter().any(fv_has_refs),
        FilterValue::Expr { expr } => expr.args.iter().any(fv_has_refs),
        FilterValue::Cond { cond } => {
            filter_has_refs(&cond.condition)
                || fv_has_refs(&cond.then)
                || fv_has_refs(&cond.or_else)
        }
        _ => false,
    }
}

/// `result_repos` is indexed by assigned op slot, so shared numeric ID spaces cannot cross repositories.
async fn deintern_response(
    client: &Client,
    db: &str,
    mut response: BatchResponse,
    result_repos: &TFxMap<u64, String>,
) -> Result<BatchResponse, ClientError> {
    // Track which repos have been refreshed in this call to avoid double-refresh.
    let mut refreshed: TFxMap<String, ()> = TFxMap::default();

    // Pre-resolve maps once per op slot. This avoids constructing owned cache
    // keys for every encoded row while preserving repository provenance.
    let field_maps: TFxMap<u64, (String, Arc<crate::interner_cache::FieldMap>)> = result_repos
        .iter()
        .map(|(slot, repo)| {
            (
                *slot,
                (
                    repo.clone(),
                    client.interner_cache().get_or_create(db, repo),
                ),
            )
        })
        .collect();
    for (slot, result) in &mut response.results {
        if let Some((repo, field_map)) = field_maps.get(&slot.0) {
            deintern_query_result(client, db, repo, result, field_map, &mut refreshed).await?;
        }
    }
    Ok(response)
}

/// De-intern one cursor page result against the repo dictionary: unknown
/// field ids trigger at most one dictionary refresh for the page, then a
/// still-unknown id is a typed protocol error.
pub(crate) async fn deintern_page(
    client: &Client,
    db: &str,
    repo: &str,
    result: &mut QueryResult,
) -> Result<(), ClientError> {
    let field_map = client.interner_cache().get_or_create(db, repo);
    let mut refreshed: TFxMap<String, ()> = TFxMap::default();
    deintern_query_result(client, db, repo, result, &field_map, &mut refreshed).await
}

/// Bound on the distinct unknown field ids collected from one result before
/// the single per-repo refresh; a hostile row cannot grow this without bound.
const MAX_COLLECTED_UNKNOWN_IDS: usize = 8;

/// Outcome of de-interning one id-keyed row: either the resolved name-keyed
/// value or the first field id missing from the cache.
enum RowDeintern {
    Resolved(QueryValue),
    Missing(u64),
}

fn push_unknown(unknown: &mut Vec<u64>, id: u64) {
    if unknown.len() < MAX_COLLECTED_UNKNOWN_IDS && !unknown.contains(&id) {
        unknown.push(id);
    }
}

/// De-intern every id-keyed row in `result` in place: `QueryRecord::IdBytes`
/// rows decode against the repo `FieldMap`, and numeric tag-22 rows
/// (`QueryRecord::Full` with a `DVal` map) resolve their field keys into
/// name-keyed `Direct` rows. Unknown field ids trigger one dictionary refresh
/// per repo (bounded by `refreshed`), then the naming retries; a still-unknown
/// id after that refresh is a typed protocol error naming it.
async fn deintern_query_result(
    client: &Client,
    db: &str,
    repo: &str,
    result: &mut QueryResult,
    field_map: &Arc<crate::interner_cache::FieldMap>,
    refreshed: &mut TFxMap<String, ()>,
) -> Result<(), ClientError> {
    // Pass 1: bounded scan collecting the unknown field ids of the result.
    let mut unknown: Vec<u64> = Vec::new();
    for record in &result.records {
        if let QueryRecord::IdBytes(ref bytes) = *record {
            if let RowDeintern::Missing(id) = deintern_id_bytes_row(bytes.as_ref(), field_map)? {
                push_unknown(&mut unknown, id);
            }
        } else if let QueryRecord::Full(DVal::Map(fields), _) = &*record {
            if let Err(id) = dval_row_map(fields, field_map) {
                push_unknown(&mut unknown, id);
            }
        }
    }
    // One refresh per repo per response: a malicious id cannot drive more.
    if !unknown.is_empty() && !refreshed.contains_key(repo) {
        client.refresh_repo(db, repo).await?;
        refreshed.insert(repo.to_string(), ());
    }
    // Pass 2: translate in place; a still-unknown id fails closed naming it.
    for record in &mut result.records {
        if let QueryRecord::IdBytes(ref bytes) = *record {
            let value = match deintern_id_bytes_row(bytes.as_ref(), field_map)? {
                RowDeintern::Resolved(value) => value,
                RowDeintern::Missing(id) => {
                    return Err(ClientError::Protocol(format!(
                        "de-intern: field id {id} is not in the dictionary of repo '{repo}' after one refresh (db={db})"
                    )));
                }
            };
            *record = QueryRecord::Direct(value);
        } else if let QueryRecord::Full(DVal::Map(fields), _) = &*record {
            let value = dval_row_map(fields, field_map).map_err(|id| {
                ClientError::Protocol(format!(
                    "de-intern: field id {id} is not in the dictionary of repo '{repo}' after one refresh (db={db})"
                ))
            })?;
            *record = QueryRecord::Direct(value);
        }
    }
    Ok(())
}

/// Resolve a numeric tag-22 row's id-keyed `DVal` map into a name-keyed
/// `QueryValue` map. Returns the first field id missing from `field_map` as
/// `Err(id)` so the caller can refresh and retry.
fn dval_row_map(
    fields: &TMap<FieldId, DVal>,
    field_map: &crate::interner_cache::FieldMap,
) -> Result<QueryValue, u64> {
    let mut map = shamir_collections::new_map();
    for (id, value) in fields {
        let key = field_map.name_of(id.get()).ok_or(id.get())?;
        map.insert(key, dval_to_value(value, field_map)?);
    }
    Ok(QueryValue::Map(map))
}

/// Convert a `DVal` operand tree into its `QueryValue` view, resolving every
/// nested map key through `field_map`. Executable operand nodes and
/// reflective keys carry no literal value here and resolve to `Null`.
fn dval_to_value(
    dval: &DVal,
    field_map: &crate::interner_cache::FieldMap,
) -> Result<QueryValue, u64> {
    Ok(match dval {
        DVal::Null => QueryValue::Null,
        DVal::Bool(v) => QueryValue::Bool(*v),
        DVal::Int(v) => QueryValue::Int(*v),
        // Not produced by row payloads here (all scalars are signed);
        // carried as Null rather than mis-typed.
        DVal::Uint(_) => QueryValue::Null,
        DVal::Float(v) => QueryValue::F64(*v),
        DVal::Binary(v) => QueryValue::Bin(v.clone()),
        DVal::String(v) => QueryValue::Str(v.clone()),
        DVal::Array(items) => QueryValue::List(
            items
                .iter()
                .map(|item| dval_to_value(item, field_map))
                .collect::<Result<Vec<QueryValue>, u64>>()?,
        ),
        DVal::Map(fields) => {
            let mut map = shamir_collections::new_map();
            for (id, value) in fields {
                let key = field_map.name_of(id.get()).ok_or(id.get())?;
                map.insert(key, dval_to_value(value, field_map)?);
            }
            QueryValue::Map(map)
        }
        DVal::Executable(_) | DVal::ReflectiveKey { .. } => QueryValue::Null,
    })
}

/// De-intern one id-keyed row, reporting the first unknown field id instead
/// of failing so the caller can refresh the dictionary once and retry.
fn deintern_id_bytes_row(
    bytes: &[u8],
    field_map: &crate::interner_cache::FieldMap,
) -> Result<RowDeintern, ClientError> {
    let view = validated_row_view(bytes)?;
    let missing = Cell::new(None);
    let resolver = |id: u64| match field_map.name_of(id) {
        Some(name) => Some(name),
        None => {
            if missing.get().is_none() {
                missing.set(Some(id));
            }
            None
        }
    };
    match record_view_deintern_with(&view, &resolver) {
        Ok(value) => Ok(RowDeintern::Resolved(value)),
        Err(_) => match missing.get() {
            Some(id) => Ok(RowDeintern::Missing(id)),
            None => Err(ClientError::Protocol(
                "de-intern: id-keyed row could not be resolved".into(),
            )),
        },
    }
}

fn validated_row_view(bytes: &[u8]) -> Result<RecordView<'_>, ClientError> {
    let invalid = || ClientError::Protocol("de-intern: malformed id-keyed row".into());
    let mut decoder = rmp_serde::Deserializer::new(std::io::Cursor::new(bytes));
    decoder.set_max_depth(128);
    InnerValue::deserialize(&mut decoder).map_err(|_| invalid())?;
    if decoder.get_ref().position() != bytes.len() as u64 {
        return Err(invalid());
    }
    let view = RecordView::new(bytes).map_err(|_| invalid())?;
    if !complete_map(&view) {
        return Err(invalid());
    }
    Ok(view)
}

#[cfg(test)]
fn try_deintern_map(
    bytes: &[u8],
    field_map: &crate::interner_cache::FieldMap,
) -> Result<Option<QueryValue>, ClientError> {
    match deintern_id_bytes_row(bytes, field_map)? {
        RowDeintern::Resolved(value) => Ok(Some(value)),
        RowDeintern::Missing(_) => Ok(None),
    }
}

fn complete_map(view: &RecordView<'_>) -> bool {
    let mut ids = BTreeSet::new();
    for (key, value) in view.fields() {
        if !ids.insert(key.id()) || !complete_value(&value) {
            return false;
        }
    }
    ids.len() == view.len()
}

fn complete_value(value: &RecordValue<'_>) -> bool {
    match value {
        RecordValue::Map(view) => complete_map(view),
        RecordValue::Arr(seq) => {
            let mut count = 0;
            for value in seq.iter() {
                if !complete_value(&value) {
                    return false;
                }
                count += 1;
            }
            count == seq.len()
        }
        _ => true,
    }
}

#[cfg(test)]
mod hostile_input;
