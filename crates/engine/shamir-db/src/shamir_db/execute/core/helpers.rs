//! Shared helper functions used across admin executor sub-modules.

use crate::query::batch::BatchError;
use crate::query::read::DdlOpState;
use crate::query::read::{QueryRecord, QueryResult, QueryStats};
use crate::query::FilterValue;
use crate::types::common::TMap;
use crate::types::value::QueryValue;
use shamir_engine::index2::kind::IndexKind;
use shamir_query_types::read::query_result::QueryResultValue;
use shamir_query_types::read::receipts::{
    BindingDestination, ListPublicationsReceipt, ListSubscriptionsReceipt, PublicationCatalogueRow,
    PublicationScope, SeedIdentityRow, SeedReceiptRow, SubscriptionCatalogueRow, TypedReplyDto,
};
use shamir_query_types::read::{NavStep, OpSlot};
use shamir_query_types::write::DVal;
use shamir_types::types::record_id::RecordId;

/// Kind label and uniqueness of an index2-registry index (DESCRIBE / LIST).
pub(super) fn index2_kind(kind: &IndexKind) -> (QueryValue, bool) {
    let (label, unique) = match kind {
        IndexKind::Btree { unique } => ("btree", *unique),
        IndexKind::Fts { .. } => ("fulltext", false),
        IndexKind::Functional(_) => ("functional", false),
        IndexKind::Vector(_) => ("vector", false),
    };
    (QueryValue::Str(label.to_owned()), unique)
}

/// Convert a single admin reply field value to its `DVal` payload form.
///
/// Every map-valued admin family now has a typed reply-record DTO, so the
/// interim map refusal was removed; a stray map still fails through
/// `query_value_to_dval` on its unregistered field keys.
fn admin_payload_dval(value: &QueryValue, path: &str) -> Result<DVal, BatchError> {
    query_value_to_dval(value, &|_| None).map_err(|error| match error {
        BatchError::QueryError {
            alias,
            message,
            code,
        } => BatchError::QueryError {
            alias,
            message: format!("admin reply field '{path}': {message}"),
            code: code.or_else(|| Some("unsupported_operation".to_string())),
        },
        other => other,
    })
}

/// Convert an admin reply payload into the (single) result record.
///
/// A map payload becomes a nameless `DVal::Array` in declaration order
/// (owner-sanctioned); any other payload converts directly. Conversion
/// failures surface as `BatchError` instead of producing a `Direct` row,
/// which the numeric wire serializer refuses to encode.
fn admin_payload_record(data: QueryValue) -> Result<QueryRecord, BatchError> {
    match data {
        QueryValue::Map(entries) => {
            let mut values = Vec::with_capacity(entries.len());
            for (key, value) in entries.iter() {
                values.push(admin_payload_dval(value, key)?);
            }
            Ok(QueryRecord::Result(DVal::Array(values), None))
        }
        other => Ok(QueryRecord::Result(admin_payload_dval(&other, "")?, None)),
    }
}

/// Construct a `QueryResult` for a successful admin operation.
///
/// The payload is converted to a numeric-wire-encodable result record via
/// `admin_payload_record`; conversion failures are returned as `BatchError`
/// rather than embedded in the result.
pub(super) fn admin_result(data: QueryValue) -> Result<QueryResult, BatchError> {
    let record = admin_payload_record(data)?;
    Ok(QueryResult {
        receipt: None,
        records: vec![record],
        stats: Some(QueryStats {
            index_used: None,
            records_scanned: 0,
            records_returned: 1,
            execution_time_us: 0,
        }),
        pagination: None,
        value: None,
        explain: None,
        skipped: false,
        versions: None,
        corrupt_records: Vec::new(),
        op_id: None,
        ddl_status: None,
    })
}

/// Construct a `QueryResult` for a successful DDL operation with an operation ID.
///
/// This is the central place for stamping `op_id` into DDL results (RFC §3.2).
/// The `op_id` is minted at dispatch time for recoverable DDL ops and passed
/// through the DDL handler chain; this variant of `admin_result` attaches it
/// to the `QueryResult` that gets returned to the client.
///
/// The payload is routed through `admin_payload_record`; conversion errors
/// propagate to the caller as `BatchError`.
///
/// The `ddl_status` field is populated ONLY for the inline-succeeded common case
/// (i.e., `Succeeded`). For crash-recovered operations, the client MUST poll
/// via `DbRequest::GetDdlOpStatus` to see `SucceededViaCrashRecovery`.
pub(super) fn admin_result_with_op_id(
    data: QueryValue,
    op_id: RecordId,
) -> Result<QueryResult, BatchError> {
    admin_result_with_op_id_at(data, op_id, std::time::SystemTime::now())
}

pub(super) fn admin_result_with_op_id_at(
    data: QueryValue,
    op_id: RecordId,
    now: std::time::SystemTime,
) -> Result<QueryResult, BatchError> {
    let completed_at = system_time_to_unix_millis(now).ok();
    let record = admin_payload_record(data)?;
    Ok(QueryResult {
        receipt: None,
        records: vec![record],
        stats: Some(QueryStats {
            index_used: None,
            records_scanned: 0,
            records_returned: 1,
            execution_time_us: 0,
        }),
        pagination: None,
        value: None,
        explain: None,
        skipped: false,
        versions: None,
        corrupt_records: Vec::new(),
        op_id: Some(op_id),
        ddl_status: completed_at.map(|completed_at| DdlOpState::Succeeded { completed_at }),
    })
}

/// Construct a `QueryResult` for a successful admin operation whose reply
/// is an existing typed reply DTO (numeric reply-record slot). Mirrors
/// [`admin_result`]'s skeleton with the single record being the typed DTO.
pub(super) fn admin_typed_result(dto: TypedReplyDto) -> Result<QueryResult, BatchError> {
    Ok(QueryResult {
        receipt: None,
        records: vec![QueryRecord::TypedReply(Box::new(dto))],
        stats: Some(QueryStats {
            index_used: None,
            records_scanned: 0,
            records_returned: 1,
            execution_time_us: 0,
        }),
        pagination: None,
        value: None,
        explain: None,
        skipped: false,
        versions: None,
        corrupt_records: Vec::new(),
        op_id: None,
        ddl_status: None,
    })
}

/// Convert a clock reading to the DDL status timestamp, rejecting pre-epoch values.
pub(super) fn system_time_to_unix_millis(time: std::time::SystemTime) -> Result<u64, BatchError> {
    time.duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .map_err(|error| BatchError::QueryError {
            alias: String::new(),
            message: format!("system clock precedes UNIX_EPOCH: {error}"),
            code: Some("internal_error".to_string()),
        })
}

/// Serialize any `serde::Serialize` value to `QueryValue` via msgpack round-trip.
///
/// Used at call sites where a typed struct (e.g. `BufferConfigDto`,
/// `ChangelogEvent`, `ResourceRef`) must be embedded in an admin response
/// `QueryValue` but has no direct `→ QueryValue` conversion. The msgpack
/// codec is byte-identical to the wire, so this is lossless.
pub(super) fn to_qv<T: serde::Serialize>(v: &T) -> Result<QueryValue, BatchError> {
    let bytes = rmp_serde::to_vec_named(v).map_err(|error| BatchError::QueryError {
        alias: String::new(),
        message: format!("failed to serialize admin response value: {error}"),
        code: Some("internal_error".to_string()),
    })?;
    rmp_serde::from_slice::<QueryValue>(&bytes).map_err(|error| BatchError::QueryError {
        alias: String::new(),
        message: format!("failed to decode admin response value: {error}"),
        code: Some("internal_error".to_string()),
    })
}

/// Map a typed [`crate::DbError`] onto a coded [`BatchError`] so the admin
/// dispatch surface keeps its machine-readable `code` (S5c-X PR8b-2: the
/// subscription-binding guards surface typed catalogue/validation errors).
pub(super) fn db_error_to_batch(error: crate::DbError) -> BatchError {
    let code = error.code().map(str::to_string);
    BatchError::QueryError {
        alias: String::new(),
        message: error.to_string(),
        code,
    }
}

/// Round-5 (B4): dispatch conversion for the binding-guard refusals. The
/// two typed guard variants map to their DEDICATED wire codes with the
/// builder's complete detail text; everything else falls back to the
/// generic [`db_error_to_batch`]. Every caller of
/// `ensure_destinations_unbound` / `ensure_drop_allowed` on the
/// admin-dispatch surface routes through this so the codes survive
/// (`replication_destination_bound` / `replication_destination_quarantined`).
pub(super) fn repl_guard_error_to_batch(error: crate::DbError) -> BatchError {
    match error {
        crate::DbError::ReplicationDestinationBound { detail } => {
            BatchError::query_coded("", "replication_destination_bound", detail)
        }
        crate::DbError::ReplicationDestinationQuarantined { detail } => {
            BatchError::query_coded("", "replication_destination_quarantined", detail)
        }
        other => db_error_to_batch(other),
    }
}

/// Rejects path-traversal characters in database and repository names.
///
/// Only `[A-Za-z0-9_-]` is allowed — no `/`, `\`, `:`, `.`, or any
/// non-ASCII byte. Empty strings are also rejected.
pub(super) fn validate_name_component(s: &str, label: &str) -> Result<(), BatchError> {
    if s.is_empty() {
        return Err(BatchError::QueryError {
            alias: String::new(),
            message: format!("{} must not be empty", label),
            code: None,
        });
    }
    if s == "." || s == ".." {
        return Err(BatchError::QueryError {
            alias: String::new(),
            message: format!("{} must not be '.' or '..'", label),
            code: None,
        });
    }
    for ch in s.chars() {
        if !ch.is_ascii_alphanumeric() && ch != '_' && ch != '-' {
            return Err(BatchError::QueryError {
                alias: String::new(),
                message: format!(
                    "{} contains disallowed character '{}': \
                     only [A-Za-z0-9_-] are permitted",
                    label, ch
                ),
                code: None,
            });
        }
    }
    Ok(())
}

/// Map the wire DTO into the storage struct without dragging the
/// storage crate's serde-compatible-by-coincidence layout into
/// the API contract — the two types are intentionally distinct.
pub(super) fn storage_from_dto(
    dto: &crate::query::admin::BufferConfigDto,
) -> crate::storage::storage_membuffer::MemBufferConfig {
    crate::storage::storage_membuffer::MemBufferConfig {
        max_bytes: dto.max_bytes,
        max_entries: dto.max_entries,
        ttl_ms: dto.ttl_ms,
        flush_interval_ms: dto.flush_interval_ms,
        flush_batch_size: dto.flush_batch_size,
    }
}

pub(super) fn dto_from_storage(
    cfg: &crate::storage::storage_membuffer::MemBufferConfig,
) -> crate::query::admin::BufferConfigDto {
    crate::query::admin::BufferConfigDto {
        max_bytes: cfg.max_bytes,
        max_entries: cfg.max_entries,
        ttl_ms: cfg.ttl_ms,
        flush_interval_ms: cfg.flush_interval_ms,
        flush_batch_size: cfg.flush_batch_size,
    }
}

/// Apply only the fields the patch actually set; leave the rest
/// alone. Double-option semantics for `ttl_ms`: `Some(None)` ↔
/// "clear TTL"; `Some(Some(v))` ↔ "set TTL"; `None` ↔ "untouched".
pub(super) fn apply_patch(
    cfg: &mut crate::storage::storage_membuffer::MemBufferConfig,
    patch: &crate::query::admin::BufferConfigPatch,
) {
    if let Some(v) = patch.max_bytes {
        cfg.max_bytes = v;
    }
    if let Some(v) = patch.max_entries {
        cfg.max_entries = v;
    }
    if let Some(v) = patch.ttl_ms {
        cfg.ttl_ms = v;
    }
    if let Some(v) = patch.flush_interval_ms {
        cfg.flush_interval_ms = v;
    }
    if let Some(v) = patch.flush_batch_size {
        cfg.flush_batch_size = v;
    }
}

/// T3: look up a table's `MvccStore` and apply a retention policy.
///
/// `per_table_mvcc` is lazily populated on first `get_table()`, so we
/// force table instantiation first, then resolve the store by token.
/// If the table has no MvccStore entry (shouldn't happen for a real
/// table), the policy is skipped gracefully — the next instantiation
/// will pick up CurrentOnly (the `MvccStore::new` default).
pub(super) async fn apply_table_retention(
    shamir: &super::super::shamir_db::ShamirDb,
    db_name: &str,
    repo: &str,
    table: &str,
    policy: crate::engine::repo::MvccRetention,
) -> Result<(), BatchError> {
    let err = |msg: String| BatchError::QueryError {
        alias: String::new(),
        message: msg,
        code: None,
    };
    let db = shamir
        .get_db(db_name)
        .ok_or_else(|| err(format!("Database '{}' not found", db_name)))?;
    let repo_instance = db
        .get_repo(repo)
        .ok_or_else(|| err(format!("Repository '{}' not found", repo)))?;
    let permit = repo_instance
        .write_domain()
        .admit()
        .await
        .map_err(|e| err(e.to_string()))?;
    let _table = repo_instance
        .get_table_admitted(table, &permit)
        .await
        .map_err(|e| err(e.to_string()))?;
    let token = crate::engine::table::table_token_for(table);
    if let Some(mvcc) = repo_instance.per_table_mvcc().get_sync(&token) {
        mvcc.set_retention(policy).map_err(err)?;
    }
    Ok(())
}

/// T4-purge: resolve the live `MvccStore` for `(db, repo, table)`.
///
/// Mirrors [`apply_table_retention`]'s lookup but RETURNS the store
/// (needed so the caller can read its clock and run the purge). Forces
/// table instantiation first (`per_table_mvcc` is lazily populated on
/// first `get_table`). Errors clearly on unknown db / repo / table or
/// a table with no MvccStore entry.
pub(super) async fn resolve_table_mvcc(
    shamir: &super::super::shamir_db::ShamirDb,
    db_name: &str,
    repo: &str,
    table: &str,
) -> Result<std::sync::Arc<shamir_tx::MvccStore>, BatchError> {
    let err = |msg: String| BatchError::QueryError {
        alias: String::new(),
        message: msg,
        code: None,
    };
    let db = shamir
        .get_db(db_name)
        .ok_or_else(|| err(format!("Database '{}' not found", db_name)))?;
    // Force the lazy MvccStore entry for this table.
    let _ = db
        .get_table(repo, table)
        .await
        .map_err(|e| err(e.to_string()))?;
    let repo_instance = db
        .get_repo(repo)
        .ok_or_else(|| err(format!("Repository '{}' not found", repo)))?;
    let token = crate::engine::table::table_token_for(table);
    repo_instance
        .per_table_mvcc()
        .get_sync(&token)
        .map(|entry| std::sync::Arc::clone(&entry))
        .ok_or_else(|| {
            err(format!(
                "Table '{}.{}' has no MvccStore (History/Purge require an MVCC-backed table)",
                repo, table
            ))
        })
}

/// Convert a `FilterValue` literal to a `QueryValue`.
///
/// Literals (Null / Bool / Int / Float / String / Binary / Array) are mapped
/// directly. `$query` / `QueryRef` variants are resolved against
/// `resolved_refs` — the same value-first / records-second rules as the
/// filter evaluator (Phase 2). Other dynamic variants (`$ref`, `$fn`,
/// `$expr`, `$cond`) collapse to `Null` here — **not** because they're
/// meaningless (they now evaluate correctly in `resolve_filter_query`,
/// #635) but because this is a genuinely separate, record-free resolver
/// for `Call` op positional params: there is no `RecordRef`/`Interner`/
/// `FilterContext` in scope here to compile a `$cond`'s `Filter` condition
/// or resolve a `$ref` field path against. Wiring those variants through
/// would require plumbing a record + interner into every `Call`-param call
/// site — out of scope for #635; tracked separately if Call params ever
/// need `$cond`/`$expr`/`$fn`/`$ref` support.
pub(super) fn filter_value_to_query_value(
    fv: &FilterValue,
    resolved_refs: &TMap<OpSlot, QueryResult>,
    names: &dyn Fn(u64) -> Option<String>,
) -> QueryValue {
    match fv {
        FilterValue::Null => QueryValue::Null,
        FilterValue::Bool(b) => QueryValue::Bool(*b),
        FilterValue::Int(i) => QueryValue::Int(*i),
        FilterValue::Float(f) => QueryValue::F64(*f),
        FilterValue::String(s) => QueryValue::Str(s.clone()),
        FilterValue::Binary(b) => QueryValue::Bin(b.clone()),
        FilterValue::Array(arr) => QueryValue::List(
            arr.iter()
                .map(|v| filter_value_to_query_value(v, resolved_refs, names))
                .collect(),
        ),
        FilterValue::QueryRef { reference } => {
            let Some(qr) = resolved_refs.get(&reference.op) else {
                return QueryValue::Null;
            };
            // Same value-first / records-second rule as the filter
            // evaluator: a Call result lives in `value` (a numeric `DVal`),
            // a Read result lives in `records`.
            if let Some(value) = &qr.value {
                match value {
                    QueryResultValue::Call(dval) => {
                        let Some(dv) = navigate_dval(dval, &reference.steps) else {
                            return QueryValue::Null;
                        };
                        return dval_to_query_value(&dv, names);
                    }
                    // Unresolved / sub-batch / loop / grant values have no
                    // record-free interpretation for a positional param.
                    _ => return QueryValue::Null,
                }
            }
            let steps = &reference.steps;
            match steps.first() {
                None => {
                    let rows: Vec<QueryValue> = qr
                        .records
                        .iter()
                        .map(|record| {
                            navigate_read_record(record, steps, names).unwrap_or(QueryValue::Null)
                        })
                        .collect();
                    QueryValue::List(rows)
                }
                Some(NavStep::Index(i)) => {
                    let Some(idx) = usize::try_from(*i).ok() else {
                        return QueryValue::Null;
                    };
                    let Some(record) = qr.records.get(idx) else {
                        return QueryValue::Null;
                    };
                    navigate_read_record(record, &steps[1..], names).unwrap_or(QueryValue::Null)
                }
                Some(NavStep::All) => QueryValue::List(
                    qr.records
                        .iter()
                        .filter_map(|record| navigate_read_record(record, &steps[1..], names))
                        .collect(),
                ),
                Some(NavStep::Count) => QueryValue::Int(qr.records.len() as i64),
                Some(_) => QueryValue::Null,
            }
        }
        // $ref / $fn / $expr / $cond / $param — not meaningful as positional
        // params here (no record context to resolve against): collapse to
        // Null.  Logged at warn-level so a dynamic marker silently reaching a
        // function's positional arg is discoverable rather than invisible.
        fv @ (FilterValue::FieldRef { .. }
        | FilterValue::FnCall { .. }
        | FilterValue::Expr { .. }
        | FilterValue::Cond { .. }
        | FilterValue::Param { .. }
        | FilterValue::LiteralKey { .. }
        | FilterValue::Navigation { .. }
        | FilterValue::LiteralDocument { .. }
        | FilterValue::Reactive { .. }) => {
            log::warn!(
                "Call param resolver: {:?} marker is not supported here \
                 (no record context for $ref/$fn/$expr/$cond) — collapsing to \
                 Null",
                fv
            );
            QueryValue::Null
        }
    }
}

/// Navigate `$query` steps through one Read `QueryRecord`, rendering the
/// resulting `DVal` leaf to the string-keyed presentation through `names`.
fn navigate_read_record(
    record: &QueryRecord,
    steps: &[NavStep],
    names: &dyn Fn(u64) -> Option<String>,
) -> Option<QueryValue> {
    match (record, steps.first()) {
        (_, Some(NavStep::Identity)) => {
            let id = match record {
                QueryRecord::Full(_, id)
                | QueryRecord::Result(_, id)
                | QueryRecord::Projection(_, id) => *id,
                QueryRecord::Inserted(row) => row.id,
                _ => None,
            }?;
            let value = QueryValue::Str(id.to_string());
            if steps.len() == 1 {
                Some(value)
            } else {
                navigate_named_query_value(&value, &steps[1..], names)
            }
        }
        (QueryRecord::Direct(value), _) => navigate_named_query_value(value, steps, names),
        (QueryRecord::Inserted(row), _) => navigate_named_query_value(&row.fields, steps, names),
        (QueryRecord::Full(dval, _) | QueryRecord::Result(dval, _), _) => {
            navigate_dval(dval, steps).map(|dv| dval_to_query_value(&dv, names))
        }
        (QueryRecord::Projection(values, _), _) => match steps.first() {
            Some(NavStep::ProjectedColumn(slot)) => values
                .get(slot)
                .and_then(|dval| navigate_dval(dval, &steps[1..]))
                .map(|dv| dval_to_query_value(&dv, names)),
            Some(NavStep::Count) => Some(QueryValue::Int(values.len() as i64)),
            _ => None,
        },
        _ => None,
    }
}

/// Navigate typed `NavStep`s through a presentation `QueryValue`.
fn navigate_named_query_value(
    mut cur: &QueryValue,
    steps: &[NavStep],
    names: &dyn Fn(u64) -> Option<String>,
) -> Option<QueryValue> {
    for (index, step) in steps.iter().enumerate() {
        cur = match step {
            NavStep::Identity | NavStep::ProjectedColumn(_) | NavStep::NestedResult(_) => {
                return None
            }
            NavStep::Count => {
                let len = match cur {
                    QueryValue::List(items) => items.len(),
                    QueryValue::Set(items) => items.len(),
                    QueryValue::Map(entries) => entries.len(),
                    QueryValue::Str(text) => text.chars().count(),
                    QueryValue::Bin(bytes) => bytes.len(),
                    _ => 0,
                };
                return Some(QueryValue::Int(len as i64));
            }
            NavStep::Field(id) => {
                let key = names(id.get())?;
                match cur {
                    QueryValue::Map(entries) => entries.get(&key)?,
                    _ => return None,
                }
            }
            NavStep::Index(i) => {
                let idx = usize::try_from(*i).ok()?;
                match cur {
                    QueryValue::List(items) => items.get(idx)?,
                    _ => return None,
                }
            }
            NavStep::IndexFromEnd(n) => {
                let offset = usize::try_from(n.checked_neg()?).ok()?;
                if offset == 0 {
                    return None;
                }
                match cur {
                    QueryValue::List(items) => items.get(items.len().checked_sub(offset)?)?,
                    _ => return None,
                }
            }
            NavStep::All => {
                let items = match cur {
                    QueryValue::List(items) => items,
                    _ => return None,
                };
                let tail = &steps[index + 1..];
                return Some(QueryValue::List(
                    items
                        .iter()
                        .map(|item| navigate_named_query_value(item, tail, names))
                        .collect::<Option<Vec<_>>>()?,
                ));
            }
        };
    }
    Some(cur.clone())
}

/// Navigate a numeric `DVal` through `$query` reference steps.
///
/// Returns `None` when a step cannot apply (wrong shape, missing key); an
/// empty step list is the identity. `NestedResult` / `ProjectedColumn` have
/// no meaning in this record-free resolver and stop navigation.
pub(super) fn navigate_dval(dval: &DVal, steps: &[NavStep]) -> Option<DVal> {
    let mut current = dval.clone();
    for step in steps {
        current = match (step, &current) {
            (NavStep::Identity, _) => current,
            (NavStep::Field(id), DVal::Map(entries)) => entries.get(id)?.clone(),
            (NavStep::Index(_) | NavStep::IndexFromEnd(_), DVal::Array(items)) => {
                let idx = match step {
                    NavStep::Index(i) => usize::try_from(*i).ok()?,
                    NavStep::IndexFromEnd(n) => {
                        let off = usize::try_from(n.unsigned_abs()).ok()?;
                        items.len().checked_sub(off)?
                    }
                    _ => unreachable!("arm guarded"),
                };
                items.get(idx)?.clone()
            }
            (NavStep::All, DVal::Array(items)) => DVal::Array(items.clone()),
            (NavStep::Count, DVal::Array(items)) => DVal::Int(items.len() as i64),
            _ => return None,
        };
    }
    Some(current)
}

/// Lossless scalar/structural `DVal` → `QueryValue` conversion. A `DVal::Map`
/// projects onto a string-keyed `QueryValue::Map`: each `FieldId` key is named
/// through the producing repo's dictionary via `names`; an id the dictionary
/// cannot name (not a registered field of the producing repo) falls back to
/// the id's decimal string as the LOCAL map key. `Executable` operands and
/// reflective keys have no query-value form and collapse to `Null`.
pub(super) fn dval_to_query_value(
    dval: &DVal,
    names: &dyn Fn(u64) -> Option<String>,
) -> QueryValue {
    match dval {
        DVal::Null => QueryValue::Null,
        DVal::Bool(v) => QueryValue::Bool(*v),
        DVal::Int(v) => QueryValue::Int(*v),
        DVal::Uint(v) => QueryValue::from(*v),
        DVal::Float(v) => QueryValue::F64(*v),
        DVal::Binary(v) => QueryValue::Bin(v.clone()),
        DVal::String(v) => QueryValue::Str(v.clone()),
        DVal::Array(items) => QueryValue::List(
            items
                .iter()
                .map(|v| dval_to_query_value(v, names))
                .collect(),
        ),
        DVal::Map(entries) => {
            let mut out = crate::types::common::new_map();
            for (id, value) in entries.iter() {
                let key = names(id.get()).unwrap_or_else(|| id.get().to_string());
                out.insert(key, dval_to_query_value(value, names));
            }
            QueryValue::Map(out)
        }
        DVal::Executable(_) | DVal::ReflectiveKey { .. } => QueryValue::Null,
    }
}

/// Total `QueryValue` → `DVal` conversion for a `Call` result value.
///
/// Scalars map one-to-one. A `Big` integer takes the canonical `DVal` form:
/// within the signed range it is `DVal::Int`, above `i64::MAX` it is
/// `DVal::Uint` (the canonical unsigned encoding) when it fits `u64`, and
/// otherwise a typed refusal — no silent truncation. A string-keyed `Map`
/// encodes to `DVal::Map` by resolving each key through the producing
/// repo's dictionary via `field_id` (lookup-only, never minting); a key that
/// is not a registered field is a coded `unknown_field_id` refusal. A `Set`
/// and a `Decimal` have no total target and are refused with their shape
/// named.
pub(super) fn query_value_to_dval(
    value: &QueryValue,
    field_id: &dyn Fn(&str) -> Option<u64>,
) -> Result<DVal, BatchError> {
    let refuse = |message: String, code: Option<&str>| BatchError::QueryError {
        alias: String::new(),
        message,
        code: code.map(str::to_string),
    };
    match value {
        QueryValue::Null => Ok(DVal::Null),
        QueryValue::Bool(v) => Ok(DVal::Bool(*v)),
        QueryValue::Int(v) => Ok(DVal::Int(*v)),
        QueryValue::F64(v) => Ok(DVal::Float(*v)),
        QueryValue::Str(v) => Ok(DVal::String(v.clone())),
        QueryValue::Bin(v) => Ok(DVal::Binary(v.clone())),
        QueryValue::List(items) => items
            .iter()
            .map(|v| query_value_to_dval(v, field_id))
            .collect::<Result<Vec<_>, BatchError>>()
            .map(DVal::Array),
        QueryValue::Big(big) => {
            if let Ok(v) = i64::try_from(big.clone()) {
                Ok(DVal::Int(v))
            } else if let Ok(v) = u64::try_from(big.clone()) {
                Ok(DVal::Uint(v))
            } else {
                Err(refuse(
                    format!("call result integer {big} exceeds the canonical u64 range"),
                    None,
                ))
            }
        }
        QueryValue::Map(entries) => {
            let mut out: TMap<shamir_query_types::read::FieldId, DVal> = TMap::default();
            for (index, (key, value)) in entries.iter().enumerate() {
                let fid = field_id(key)
                    .and_then(shamir_query_types::read::FieldId::new)
                    .ok_or_else(|| {
                        refuse(
                            format!(
                                "guest output map key at index {index} is not a registered \
                                 field of the producing repo"
                            ),
                            Some("unknown_field_id"),
                        )
                    })?;
                out.insert(fid, query_value_to_dval(value, field_id)?);
            }
            Ok(DVal::Map(out))
        }
        QueryValue::Set(_) => Err(refuse("call result set has no DVal form".to_string(), None)),
        QueryValue::Dec(_) => Err(refuse(
            "call result decimal has no DVal form".to_string(),
            None,
        )),
    }
}

// ── replication catalogue rows (reply ids 11/12): strict record → DTO ────────
//
// The stored `subscriptions` / `publications` records are name-keyed maps
// (the producer spellings in `admin_replication.rs` and
// `replication_seed/catalogue.rs`). Conversion is strict: a required field
// that is missing or of the wrong shape is a code-less `QueryError`; an
// optional field absent → `None`, explicit `Null` → `Some(None)`, a value →
// `Some(Some(v))` (double-option wire semantics).

fn repl_err(msg: String) -> BatchError {
    BatchError::QueryError {
        alias: String::new(),
        message: msg,
        code: None,
    }
}

fn repl_map<'a>(v: &'a QueryValue, what: &str) -> Result<&'a TMap<String, QueryValue>, BatchError> {
    match v {
        QueryValue::Map(m) => Ok(m),
        _ => Err(repl_err(format!(
            "replication catalogue {what} must be a map"
        ))),
    }
}

fn repl_req_str(m: &TMap<String, QueryValue>, key: &str, what: &str) -> Result<String, BatchError> {
    m.get(key)
        .and_then(|v| v.as_str())
        .map(str::to_owned)
        .ok_or_else(|| {
            repl_err(format!(
                "replication catalogue {what} field '{key}' must be a string"
            ))
        })
}

fn repl_opt<T: Clone>(
    m: &TMap<String, QueryValue>,
    key: &str,
    _what: &str,
    value_of: impl Fn(&QueryValue) -> Result<T, BatchError>,
) -> Result<Option<Option<T>>, BatchError> {
    match m.get(key) {
        None => Ok(None),
        Some(QueryValue::Null) => Ok(Some(None)),
        Some(v) => Ok(Some(Some(value_of(v)?))),
    }
}

fn repl_u64(v: &QueryValue, what: &str, key: &str) -> Result<u64, BatchError> {
    match v {
        QueryValue::Int(i) if *i >= 0 => u64::try_from(*i).map_err(|_| {
            repl_err(format!(
                "replication catalogue {what} field '{key}' out of range"
            ))
        }),
        QueryValue::Big(big) => u64::try_from(big.clone()).map_err(|_| {
            repl_err(format!(
                "replication catalogue {what} field '{key}' out of range"
            ))
        }),
        _ => Err(repl_err(format!(
            "replication catalogue {what} field '{key}' must be a non-negative integer"
        ))),
    }
}

fn repl_req_u64(m: &TMap<String, QueryValue>, key: &str, what: &str) -> Result<u64, BatchError> {
    m.get(key)
        .ok_or_else(|| repl_err(format!("replication catalogue {what} is missing '{key}'")))
        .and_then(|v| repl_u64(v, what, key))
}

fn repl_opt_bool(
    m: &TMap<String, QueryValue>,
    key: &str,
    what: &str,
) -> Result<Option<Option<bool>>, BatchError> {
    repl_opt(m, key, what, |v| match v {
        QueryValue::Bool(b) => Ok(*b),
        _ => Err(repl_err(format!(
            "replication catalogue {what} field '{key}' must be a boolean"
        ))),
    })
}

fn repl_opt_str(
    m: &TMap<String, QueryValue>,
    key: &str,
    what: &str,
) -> Result<Option<Option<String>>, BatchError> {
    repl_opt(m, key, what, |v| {
        v.as_str().map(str::to_owned).ok_or_else(|| {
            repl_err(format!(
                "replication catalogue {what} field '{key}' must be a string"
            ))
        })
    })
}

/// One publication scope: `{db, repo?, table?}` with double-option optionals.
fn repl_scope(v: &QueryValue) -> Result<PublicationScope, BatchError> {
    let m = repl_map(v, "publication scope")?;
    Ok(PublicationScope {
        db: repl_req_str(m, "db", "publication scope")?,
        repo: repl_opt_str(m, "repo", "publication scope")?,
        table: repl_opt_str(m, "table", "publication scope")?,
    })
}

/// One publications catalogue record: `{name, scopes: [scope]}`.
pub(super) fn repl_publication_row(
    record: &QueryValue,
) -> Result<PublicationCatalogueRow, BatchError> {
    let m = repl_map(record, "publication record")?;
    let scopes = match m.get("scopes") {
        Some(QueryValue::List(items)) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(repl_scope(item)?);
            }
            out
        }
        _ => {
            return Err(repl_err(
                "replication catalogue publication record 'scopes' must be a list".to_string(),
            ))
        }
    };
    Ok(PublicationCatalogueRow {
        name: repl_req_str(m, "name", "publication record")?,
        scopes,
    })
}

/// One binding destination: `{db, repo}`.
fn repl_destination(v: &QueryValue) -> Result<BindingDestination, BatchError> {
    let m = repl_map(v, "binding destination")?;
    Ok(BindingDestination {
        db: repl_req_str(m, "db", "binding destination")?,
        repo: repl_req_str(m, "repo", "binding destination")?,
    })
}

/// Source repository identity of a stored seed receipt.
fn repl_identity(v: &QueryValue) -> Result<SeedIdentityRow, BatchError> {
    let m = repl_map(v, "seed receipt identity")?;
    let lineage = match m.get("lineage_id") {
        Some(QueryValue::Bin(bytes)) if bytes.len() == 16 => {
            let mut out = [0u8; 16];
            out.copy_from_slice(bytes);
            out
        }
        Some(QueryValue::List(items)) if items.len() == 16 => {
            let mut out = [0u8; 16];
            for (i, item) in items.iter().enumerate() {
                out[i] = repl_u64(item, "seed receipt identity", "lineage_id")? as u8;
            }
            out
        }
        _ => {
            return Err(repl_err(
                "replication catalogue seed receipt 'lineage_id' must be 16 bytes".to_string(),
            ))
        }
    };
    Ok(SeedIdentityRow {
        lineage_id: lineage,
        history_epoch: repl_req_u64(m, "history_epoch", "seed receipt identity")?,
    })
}

/// A stored seed receipt (`to_qv` of `SeedReceipt`).
fn repl_seed_receipt(v: &QueryValue) -> Result<SeedReceiptRow, BatchError> {
    let m = repl_map(v, "seed receipt")?;
    Ok(SeedReceiptRow {
        artifact_digest: repl_req_str(m, "artifact_digest", "seed receipt")?,
        source_db: repl_req_str(m, "source_db", "seed receipt")?,
        source_repo: repl_req_str(m, "source_repo", "seed receipt")?,
        source_identity: repl_identity(m.get("source_identity").ok_or_else(|| {
            repl_err("replication catalogue seed receipt is missing 'source_identity'".to_string())
        })?)?,
        schema_digest: repl_req_str(m, "schema_digest", "seed receipt")?,
        source_version: repl_req_u64(m, "source_version", "seed receipt")?,
        local_baseline: repl_req_u64(m, "local_baseline", "seed receipt")?,
    })
}

/// One subscriptions catalogue record (the `SeedCatalogueLiveStatus`
/// FieldTable::Top spellings).
pub(super) fn repl_subscription_row(
    record: &QueryValue,
) -> Result<SubscriptionCatalogueRow, BatchError> {
    let m = repl_map(record, "subscription record")?;
    let destinations =
        match m.get("binding_destinations") {
            Some(QueryValue::List(items)) => {
                let mut out = Vec::with_capacity(items.len());
                for item in items {
                    out.push(repl_destination(item)?);
                }
                out
            }
            _ => return Err(repl_err(
                "replication catalogue subscription record 'binding_destinations' must be a list"
                    .to_string(),
            )),
        };
    Ok(SubscriptionCatalogueRow {
        name: repl_req_str(m, "name", "subscription record")?,
        upstream: repl_req_str(m, "upstream", "subscription record")?,
        publication: repl_req_str(m, "publication", "subscription record")?,
        profile: repl_req_str(m, "profile", "subscription record")?,
        binding_version: repl_req_u64(m, "binding_version", "subscription record")?,
        binding_generation: repl_req_u64(m, "binding_generation", "subscription record")?,
        binding_destinations: destinations,
        state: repl_req_str(m, "state", "subscription record")?,
        seed_receipt: repl_opt(m, "seed_receipt", "subscription record", repl_seed_receipt)?,
        resync_from_receipt: repl_opt(
            m,
            "resync_from_receipt",
            "subscription record",
            repl_seed_receipt,
        )?,
        quarantined: repl_opt_bool(m, "quarantined", "subscription record")?,
        last_terminal_reason: repl_opt_str(m, "last_terminal_reason", "subscription record")?,
        status_message: repl_opt_str(m, "status_message", "subscription record")?,
        seed_resume_validated: repl_opt_bool(m, "seed_resume_validated", "subscription record")?,
    })
}

/// Reply id 12 typed result from every stored `publications` record.
pub(super) fn repl_publications_result(records: &[QueryValue]) -> Result<QueryResult, BatchError> {
    admin_typed_result(TypedReplyDto::ListPublications(ListPublicationsReceipt {
        publications: records
            .iter()
            .map(repl_publication_row)
            .collect::<Result<Vec<_>, _>>()?,
    }))
}

/// Reply id 11 typed result from every stored `subscriptions` record.
pub(super) fn repl_subscriptions_result(records: &[QueryValue]) -> Result<QueryResult, BatchError> {
    admin_typed_result(TypedReplyDto::ListSubscriptions(ListSubscriptionsReceipt {
        subscriptions: records
            .iter()
            .map(repl_subscription_row)
            .collect::<Result<Vec<_>, _>>()?,
    }))
}
