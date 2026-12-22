use super::super::wasm_function::{
    read_guest_mem, write_bytes_to_guest, write_value_to_guest, HostState,
};
use crate::gateway::db_gateway::DbGatewayError;
use crate::runtime::context::wire_lower::{LoweredRequest, RequestLowerer};
use crate::runtime::context::wire_request::{decode_wire_request, WireRequest};
use crate::runtime::error::FunctionError;
use shamir_query_builder::dict::{DictError, LocalFieldDictionary};
use shamir_query_builder::shamir_query_types::batch::{BatchResponse, TransactionStatus};
use shamir_query_builder::shamir_query_types::read::{QueryRecord, QueryResult};
use shamir_query_builder::shamir_query_types::wire::codec::wire_decode;
use shamir_query_builder::shamir_query_types::wire::WireFaultCode;
use shamir_query_builder::shamir_query_types::write::DVal;
use shamir_query_builder::write::dict::{
    named_row, named_scalar_row, DictionarySnapshot, SlotLabels,
};
use shamir_types::types::common::{new_map, TMap};
use shamir_types::types::value::QueryValue;
use std::sync::Arc;

/// Wrap a gateway failure so a refusal's stable, server-minted code survives
/// the host-import boundary as a typed [`FunctionError::DbRefused`] instead of
/// trap text (guest code can never write this value).
///
/// The rendered message keeps the pre-existing `"<op>: <gateway error>"` form;
/// an uncoded gateway failure keeps its message and simply carries no code.
fn gateway_refusal(op: &str, error: DbGatewayError) -> wasmtime::Error {
    wasmtime::Error::new(FunctionError::DbRefused {
        code: error.code().map(str::to_string),
        message: format!("{op}: {error}"),
    })
}

// ── Async host imports: db_get / db_insert / db_query (slice 8b) ───────
//
// Same three-phase borrow dance as host_call:
// 1. Read table-name (utf8) + key/doc/filter bytes (msgpack) from guest.
// 2. Clone Arc<dyn DbGateway> + repo from caller.data().
// 3. Drop Caller borrows, await the gateway method.
// 4. Re-acquire Caller, alloc + write result.

/// Host implementation of `db_get(table_ptr, table_len, key_ptr, key_len) -> i64`.
///
/// Reads a record from `repo.table` by the given key (msgpack `QueryValue`).
/// Returns 0 if not found, or the packed pointer to the record's msgpack.
pub(in crate::wasm) fn host_db_get(
    mut caller: wasmtime::Caller<'_, HostState>,
    (table_ptr, table_len, key_ptr, key_len): (i32, i32, i32, i32),
) -> Box<dyn std::future::Future<Output = Result<i64, wasmtime::Error>> + Send + '_> {
    Box::new(async move {
        // Phase 1: read inputs (sync).
        let table_bytes;
        let key_bytes;
        let db;
        let repo;
        {
            let memory = caller
                .get_export("memory")
                .and_then(|e| e.into_memory())
                .ok_or_else(|| wasmtime::Error::msg("db_get: missing export `memory`"))?;

            table_bytes = read_guest_mem(memory.data(&caller), table_ptr, table_len)?;
            key_bytes = read_guest_mem(memory.data(&caller), key_ptr, key_len)?;

            let state = caller.data();
            db = state.db.clone();
            repo = state.repo.clone();
        }

        let table = String::from_utf8(table_bytes)
            .map_err(|_| wasmtime::Error::msg("db_get: table name is not valid UTF-8"))?;
        let key = QueryValue::from_bytes(&key_bytes)
            .map_err(|e| wasmtime::Error::msg(format!("db_get: key decode error: {e}")))?;

        let gateway = db.ok_or_else(|| {
            wasmtime::Error::msg("db_get: no db gateway (invoke via invoke_function_in_db)")
        })?;

        // Test-only: observe the active Store's actual remaining fuel at the
        // import boundary (real `Store::get_fuel`, not a derived estimate) so
        // cancellation tests can snapshot the active child's segment spend.
        #[cfg(test)]
        if let Some(obs) = caller.data().observer.as_ref() {
            obs.record_gate_fuel(caller.get_fuel().unwrap_or(0));
        }

        // Phase 2: await the gateway.
        let result = gateway
            .get(&repo, &table, key)
            .await
            .map_err(|e| gateway_refusal("db_get", e))?;

        // Phase 3: write result back.
        write_value_to_guest(&mut caller, result).await
    })
}

/// Host implementation of `db_insert(table_ptr, table_len, doc_ptr, doc_len) -> i64`.
///
/// Inserts a document into `repo.table`. Returns the stored record as
/// packed msgpack.
pub(in crate::wasm) fn host_db_insert(
    mut caller: wasmtime::Caller<'_, HostState>,
    (table_ptr, table_len, doc_ptr, doc_len): (i32, i32, i32, i32),
) -> Box<dyn std::future::Future<Output = Result<i64, wasmtime::Error>> + Send + '_> {
    Box::new(async move {
        let table_bytes;
        let doc_bytes;
        let db;
        let repo;
        {
            let memory = caller
                .get_export("memory")
                .and_then(|e| e.into_memory())
                .ok_or_else(|| wasmtime::Error::msg("db_insert: missing export `memory`"))?;

            table_bytes = read_guest_mem(memory.data(&caller), table_ptr, table_len)?;
            doc_bytes = read_guest_mem(memory.data(&caller), doc_ptr, doc_len)?;

            let state = caller.data();
            db = state.db.clone();
            repo = state.repo.clone();
        }

        let table = String::from_utf8(table_bytes)
            .map_err(|_| wasmtime::Error::msg("db_insert: table name is not valid UTF-8"))?;
        let doc = QueryValue::from_bytes(&doc_bytes)
            .map_err(|e| wasmtime::Error::msg(format!("db_insert: doc decode error: {e}")))?;

        let gateway = db.ok_or_else(|| {
            wasmtime::Error::msg("db_insert: no db gateway (invoke via invoke_function_in_db)")
        })?;

        let result = gateway
            .insert(&repo, &table, doc)
            .await
            .map_err(|e| gateway_refusal("db_insert", e))?;

        write_value_to_guest(&mut caller, Some(result)).await
    })
}

/// Host implementation of `db_query(table_ptr, table_len, filter_ptr, filter_len) -> i64`.
///
/// Queries `repo.table` with an optional filter. The filter is a msgpack
/// `QueryValue`; zero-length bytes means `None` (no filter / return all).
/// Returns a msgpack `Value::List` of matching records, packed.
pub(in crate::wasm) fn host_db_query(
    mut caller: wasmtime::Caller<'_, HostState>,
    (table_ptr, table_len, filter_ptr, filter_len): (i32, i32, i32, i32),
) -> Box<dyn std::future::Future<Output = Result<i64, wasmtime::Error>> + Send + '_> {
    Box::new(async move {
        let table_bytes;
        let filter_bytes;
        let db;
        let repo;
        {
            let memory = caller
                .get_export("memory")
                .and_then(|e| e.into_memory())
                .ok_or_else(|| wasmtime::Error::msg("db_query: missing export `memory`"))?;

            table_bytes = read_guest_mem(memory.data(&caller), table_ptr, table_len)?;
            filter_bytes = read_guest_mem(memory.data(&caller), filter_ptr, filter_len)?;

            let state = caller.data();
            db = state.db.clone();
            repo = state.repo.clone();
        }

        let table = String::from_utf8(table_bytes)
            .map_err(|_| wasmtime::Error::msg("db_query: table name is not valid UTF-8"))?;

        let filter =
            if filter_bytes.is_empty() {
                None
            } else {
                Some(QueryValue::from_bytes(&filter_bytes).map_err(|e| {
                    wasmtime::Error::msg(format!("db_query: filter decode error: {e}"))
                })?)
            };

        let gateway = db.ok_or_else(|| {
            wasmtime::Error::msg("db_query: no db gateway (invoke via invoke_function_in_db)")
        })?;

        let records = gateway
            .query(&repo, &table, filter)
            .await
            .map_err(|e| gateway_refusal("db_query", e))?;

        // Pack as a Value::List.
        let list_value = QueryValue::List(records);
        write_value_to_guest(&mut caller, Some(list_value)).await
    })
}

/// Host implementation of `db_execute(req_ptr, req_len) -> i64`.
///
/// Serves both guest wire forms. A named shamir-lang guest request is
/// decoded strictly, lowered through the typed builder with dictionary
/// minting (`wire_lower`), executed, and the numeric `BatchResponse` is
/// raised back to the named guest form. A numeric SDK guest request is
/// passed through to the gateway unchanged, with the reply strictly
/// validated before being returned verbatim.
pub(in crate::wasm) fn host_db_execute(
    mut caller: wasmtime::Caller<'_, HostState>,
    (req_ptr, req_len): (i32, i32),
) -> Box<dyn std::future::Future<Output = Result<i64, wasmtime::Error>> + Send + '_> {
    Box::new(async move {
        let req_bytes;
        let db;
        let repo;
        {
            let memory = caller
                .get_export("memory")
                .and_then(|e| e.into_memory())
                .ok_or_else(|| wasmtime::Error::msg("db_execute: missing export `memory`"))?;
            req_bytes = read_guest_mem(memory.data(&caller), req_ptr, req_len)?;
            let state = caller.data();
            db = state.db.clone();
            repo = state.repo.clone();
        }
        let gateway = db.ok_or_else(|| {
            wasmtime::Error::msg("db_execute: no db gateway (invoke via invoke_function_in_db)")
        })?;

        match decode_wire_request(&req_bytes)
            .map_err(|e| gateway_refusal("db_execute", DbGatewayError::Execution(e)))?
        {
            WireRequest::Numeric => {
                let raw = gateway
                    .execute(&req_bytes)
                    .await
                    .map_err(|e| gateway_refusal("db_execute", e))?;
                wire_decode::<BatchResponse>(&raw).map_err(|e| {
                    gateway_refusal(
                        "db_execute",
                        DbGatewayError::Execution(format!("execute: response decode error: {e}")),
                    )
                })?;
                write_bytes_to_guest(&mut caller, &raw).await
            }
            WireRequest::Named(named) => {
                let lowerer = RequestLowerer::new(Arc::clone(&gateway), repo.clone())
                    .await
                    .map_err(|e| gateway_refusal("db_execute", e))?;
                let lowered = lowerer
                    .lower(named)
                    .await
                    .map_err(|e| gateway_refusal("db_execute", e))?;
                let LoweredRequest {
                    bytes,
                    aliases,
                    dictionary,
                } = lowered;

                let raw = gateway
                    .execute(&bytes)
                    .await
                    .map_err(|e| gateway_refusal("db_execute", e))?;
                let mut dictionary = dictionary;
                let named_reply = raise_reply(&gateway, &repo, &aliases, &mut dictionary, &raw)
                    .await
                    .map_err(|e| gateway_refusal("db_execute", e))?;
                write_bytes_to_guest(&mut caller, &named_reply).await
            }
        }
    })
}

// ── Named reply raising (numeric BatchResponse → guest-visible named DTO) ─
//
// The real gateway answers in the numeric op-slot-keyed grammar; the guest
// codec only understands the named reply form (alias-keyed results with
// name-keyed rows and string transaction labels). This section is the
// sanctioned WASM-boundary spelling adapter for db_execute.

/// Row conversion failure that must NOT surface a numeric field id.
enum RowRaiseError {
    Dict(DictError),
    ProjectedRow,
    OpaqueRow,
}

/// Decode the numeric reply strictly; undecodable bytes are refused.
async fn raise_reply(
    gateway: &Arc<dyn crate::gateway::db_gateway::DbGateway>,
    repo: &str,
    aliases: &[String],
    dictionary: &mut LocalFieldDictionary,
    reply: &[u8],
) -> Result<Vec<u8>, DbGatewayError> {
    let response = wire_decode::<BatchResponse>(reply)
        .map_err(|e| DbGatewayError::Execution(format!("execute: response decode error: {e}")))?;
    let slot_labels: SlotLabels = new_map();

    let mut root: TMap<String, QueryValue> = new_map();
    root.insert(
        "id".to_owned(),
        QueryValue::Int(wire_i64(response.id, "id")?),
    );

    let mut results: TMap<String, QueryValue> = new_map();
    for (slot, result) in &response.results {
        // A reply can carry results for op slots the guest did not declare
        // (a canned or longer-lived peer answer): the named guest reply
        // exposes only the guest request aliases, so an unrequested slot has
        // no guest spelling and is not projected.
        let Some(alias) = aliases.get(slot.0 as usize) else {
            continue;
        };
        let records = raise_records(gateway, repo, dictionary, result, &slot_labels).await?;
        let mut entry: TMap<String, QueryValue> = new_map();
        entry.insert("records".to_owned(), QueryValue::List(records));
        if let Some(stats) = &result.stats {
            entry.insert("stats".to_owned(), raise_stats(stats)?);
        }
        if result.skipped {
            entry.insert("skipped".to_owned(), QueryValue::Bool(true));
        }
        results.insert(alias.clone(), QueryValue::Map(entry));
    }
    root.insert("results".to_owned(), QueryValue::Map(results));

    root.insert("execution_plan".to_owned(), QueryValue::List(vec![]));
    root.insert(
        "execution_time_us".to_owned(),
        QueryValue::Int(wire_i64(response.execution_time_us, "execution_time_us")?),
    );
    if let Some(transaction) = &response.transaction {
        root.insert("transaction".to_owned(), raise_transaction(transaction));
    }

    QueryValue::Map(root)
        .to_bytes()
        .map(|bytes| bytes.to_vec())
        .map_err(|e| DbGatewayError::Execution(format!("reply encode error: {e}")))
}

/// Convert one result's rows to name-keyed values; an unknown response
/// field id triggers exactly one dictionary refresh retry (the server may
/// have minted spellings this host has not seen).
async fn raise_records(
    gateway: &Arc<dyn crate::gateway::db_gateway::DbGateway>,
    repo: &str,
    dictionary: &mut LocalFieldDictionary,
    result: &QueryResult,
    slot_labels: &SlotLabels,
) -> Result<Vec<QueryValue>, DbGatewayError> {
    let mut refreshed = false;
    loop {
        let names = dictionary.reverse();
        match result
            .records
            .iter()
            .map(|record| raise_record(record, &names, slot_labels))
            .collect::<Result<Vec<_>, RowRaiseError>>()
        {
            Ok(rows) => return Ok(rows),
            Err(RowRaiseError::Dict(DictError::UnknownFieldId(_))) if !refreshed => {
                refreshed = true;
                refresh_dictionary(gateway, repo, dictionary).await?;
            }
            Err(RowRaiseError::Dict(DictError::UnknownFieldId(_))) => {
                return Err(DbGatewayError::Execution(
                    "response row field has no spelling in the repository dictionary".to_owned(),
                ))
            }
            Err(RowRaiseError::ProjectedRow) => {
                return Err(DbGatewayError::Execution(
                    "guest replies cannot carry projected rows".to_owned(),
                ))
            }
            Err(RowRaiseError::OpaqueRow) => {
                return Err(DbGatewayError::Execution(
                    "guest replies cannot carry opaque id or typed-reply rows".to_owned(),
                ))
            }
            Err(RowRaiseError::Dict(e)) => {
                return Err(DbGatewayError::Execution(format!(
                    "response row conversion failed: {e}"
                )))
            }
        }
    }
}

fn raise_record(
    record: &QueryRecord,
    names: &shamir_query_builder::write::dict::FieldNames,
    slot_labels: &SlotLabels,
) -> Result<QueryValue, RowRaiseError> {
    match record {
        QueryRecord::Full(DVal::Map(_), _)
        | QueryRecord::Result(DVal::Map(_), _)
        | QueryRecord::Projection(_, _) => named_row(record, names, slot_labels)
            .map(QueryValue::Map)
            .map_err(|e| match e {
                DictError::UnknownOutputSlot(_) => RowRaiseError::ProjectedRow,
                other => RowRaiseError::Dict(other),
            }),
        QueryRecord::Full(_, _) | QueryRecord::Result(_, _) => {
            named_scalar_row(record, names).map_err(RowRaiseError::Dict)
        }
        QueryRecord::Direct(value) => Ok(value.clone()),
        QueryRecord::Inserted(record) => Ok(record.fields.clone()),
        _ => Err(RowRaiseError::OpaqueRow),
    }
}

fn raise_stats(
    stats: &shamir_query_builder::shamir_query_types::read::QueryStats,
) -> Result<QueryValue, DbGatewayError> {
    let mut map: TMap<String, QueryValue> = new_map();
    map.insert(
        "records_scanned".to_owned(),
        QueryValue::Int(wire_i64(stats.records_scanned, "records_scanned")?),
    );
    map.insert(
        "records_returned".to_owned(),
        QueryValue::Int(wire_i64(stats.records_returned, "records_returned")?),
    );
    map.insert(
        "execution_time_us".to_owned(),
        QueryValue::Int(wire_i64(stats.execution_time_us, "execution_time_us")?),
    );
    if let Some(index) = &stats.index_used {
        map.insert("index_used".to_owned(), QueryValue::Str(index.clone()));
    }
    Ok(QueryValue::Map(map))
}

fn raise_transaction(
    transaction: &shamir_query_builder::shamir_query_types::batch::TransactionInfo,
) -> QueryValue {
    let mut map: TMap<String, QueryValue> = new_map();
    map.insert(
        "status".to_owned(),
        QueryValue::Str(status_label(transaction.status).to_owned()),
    );
    if transaction.status == TransactionStatus::Aborted {
        let label = transaction
            .reason
            .as_ref()
            .map(|fault| fault.code.label())
            .or_else(|| {
                transaction
                    .abort_code
                    .and_then(WireFaultCode::from_number)
                    .map(|code| code.label())
            })
            .unwrap_or("aborted");
        map.insert("reason".to_owned(), QueryValue::Str(label.to_owned()));
    }
    if let Some(error) = &transaction.error {
        map.insert(
            "error".to_owned(),
            QueryValue::Str(error.code.label().to_owned()),
        );
    }
    QueryValue::Map(map)
}

fn status_label(status: TransactionStatus) -> &'static str {
    match status {
        TransactionStatus::Committed => "committed",
        TransactionStatus::Aborted => "aborted",
        TransactionStatus::Indeterminate => "indeterminate",
    }
}

/// Merge one refresh delta; a stale or regressive refresh is a repo-side
/// inconsistency, never a guest mistake.
async fn refresh_dictionary(
    gateway: &Arc<dyn crate::gateway::db_gateway::DbGateway>,
    repo: &str,
    dictionary: &mut LocalFieldDictionary,
) -> Result<(), DbGatewayError> {
    let since = dictionary.watermark();
    let payload = gateway.refresh(repo, since).await?;
    let snapshot = DictionarySnapshot::decode(repo, &payload).map_err(|e| {
        DbGatewayError::Execution(format!(
            "dictionary refresh for repo {repo:?} failed to decode: {e}"
        ))
    })?;
    dictionary.apply_snapshot(&snapshot).map_err(|e| {
        DbGatewayError::Execution(format!("dictionary refresh for repo {repo:?} refused: {e}"))
    })
}

fn wire_i64(value: u64, field: &str) -> Result<i64, DbGatewayError> {
    i64::try_from(value)
        .map_err(|_| DbGatewayError::Execution(format!("execute: response {field} overflows i64")))
}

// ── Dictionary imports (fkw4, design field-id-wasm-guest §2) ──────────
//
// Same length convention for all three: the reply payload is written into
// the guest-provided `[out_ptr, out_ptr + out_cap)` window truncated, and
// the returned i64 is the FULL reply length (`len > out_cap` = retry with
// a larger buffer). Gateway failures surface as flat numeric `WireFault`
// replies (`{0: code}`), never as trap text; only a missing gateway or a
// bad guest pointer traps.

/// One msgpack uint, shortest form (the guest decoder accepts only the
/// canonical width).
fn write_mp_uint(out: &mut Vec<u8>, value: u64) {
    if value < 0x80 {
        out.push(value as u8);
    } else if value <= u64::from(u8::MAX) {
        out.extend_from_slice(&[0xcc, value as u8]);
    } else if value <= u64::from(u16::MAX) {
        out.extend_from_slice(&[0xcd]);
        out.extend_from_slice(&(value as u16).to_be_bytes());
    } else if value <= u64::from(u32::MAX) {
        out.extend_from_slice(&[0xce]);
        out.extend_from_slice(&(value as u32).to_be_bytes());
    } else {
        out.extend_from_slice(&[0xcf]);
        out.extend_from_slice(&value.to_be_bytes());
    }
}

/// Flat numeric `WireFault` reply payload `{0: code}` — the closed
/// `WireFaultCode` numbers (AccessDenied = 3, InternerQuotaExceeded = 4,
/// Internal = 10), no text members.
fn wire_fault_reply(code: u64) -> Vec<u8> {
    let mut out = Vec::with_capacity(11);
    out.push(0x81); // fixmap 1
    out.push(0x00); // key 0 (code)
    write_mp_uint(&mut out, code);
    out
}

/// Map a gateway failure to its numeric `WireFaultCode`: a permission
/// refusal is AccessDenied (3); a structured interner quota refusal is
/// InternerQuotaExceeded (4); every other dictionary-path failure folds to
/// Internal (10).
fn dictionary_fault_code(error: &DbGatewayError) -> u64 {
    match error {
        DbGatewayError::Permission { .. } => WireFaultCode::AccessDenied as u64,
        _ if error.code() == Some(WireFaultCode::InternerQuotaExceeded.label()) => {
            WireFaultCode::InternerQuotaExceeded as u64
        }
        _ => WireFaultCode::Internal as u64,
    }
}

/// Write `payload` into the guest's `[out_ptr, out_cap)` window, truncated
/// to the capacity; the return value is the full payload length.
fn write_out_buf(
    caller: &mut wasmtime::Caller<'_, HostState>,
    out_ptr: i32,
    out_cap: i32,
    payload: &[u8],
) -> Result<i64, wasmtime::Error> {
    if out_ptr < 0 || out_cap < 0 {
        return Err(wasmtime::Error::msg(
            "dictionary import: negative out pointer or capacity",
        ));
    }
    let len = i64::try_from(payload.len()).map_err(|_| wasmtime::Error::msg("reply too large"))?;
    let n = payload.len().min(out_cap as usize);
    let memory = caller
        .get_export("memory")
        .and_then(|e| e.into_memory())
        .ok_or_else(|| wasmtime::Error::msg("dictionary import: missing export `memory`"))?;
    let start = out_ptr as usize;
    let end = start + n;
    if end > memory.data_size(&mut *caller) {
        return Err(wasmtime::Error::msg(
            "dictionary import: out window past end of guest memory",
        ));
    }
    memory.data_mut(&mut *caller)[start..end].copy_from_slice(&payload[..n]);
    Ok(len)
}

/// No-gateway rejection, same shape as the other db imports.
fn no_gateway(op: &str) -> wasmtime::Error {
    wasmtime::Error::msg(format!(
        "{op}: no db gateway (invoke via invoke_function_in_db)"
    ))
}

/// Host implementation of `db_dictionary(out_ptr, out_cap) -> i64`.
///
/// Encoded `DictionarySnapshot` payload of the invocation repo. Read once
/// per invocation and cached in the Store's state (fkw4 §2); the guest
/// never re-dumps mid-invocation.
pub(in crate::wasm) fn host_db_dictionary(
    mut caller: wasmtime::Caller<'_, HostState>,
    (out_ptr, out_cap): (i32, i32),
) -> Box<dyn std::future::Future<Output = Result<i64, wasmtime::Error>> + Send + '_> {
    Box::new(async move {
        let db = caller.data().db.clone();
        let repo = caller.data().repo.clone();
        let gateway = db.ok_or_else(|| no_gateway("db_dictionary"))?;

        if let Some(snapshot) = caller.data().dictionary_snapshot.get().cloned() {
            return write_out_buf(&mut caller, out_ptr, out_cap, &snapshot);
        }
        match gateway.dictionary(&repo).await {
            Ok(payload) => {
                let snapshot = Arc::new(payload);
                let cached = Arc::clone(
                    caller
                        .data()
                        .dictionary_snapshot
                        .get_or_init(|| Arc::clone(&snapshot)),
                );
                write_out_buf(&mut caller, out_ptr, out_cap, &cached)
            }
            Err(e) => write_out_buf(
                &mut caller,
                out_ptr,
                out_cap,
                &wire_fault_reply(dictionary_fault_code(&e)),
            ),
        }
    })
}

/// Host implementation of
/// `db_touch_fields(names_ptr, names_len, out_ptr, out_cap) -> i64`.
///
/// Mints ids for the new field spellings in the msgpack names array; only
/// the server mints, read-only principals fail closed (the gateway folds a
/// denial into the flat fault reply).
pub(in crate::wasm) fn host_db_touch_fields(
    mut caller: wasmtime::Caller<'_, HostState>,
    (names_ptr, names_len, out_ptr, out_cap): (i32, i32, i32, i32),
) -> Box<dyn std::future::Future<Output = Result<i64, wasmtime::Error>> + Send + '_> {
    Box::new(async move {
        let names_bytes;
        let db;
        let repo;
        {
            let memory = caller
                .get_export("memory")
                .and_then(|e| e.into_memory())
                .ok_or_else(|| wasmtime::Error::msg("db_touch_fields: missing export `memory`"))?;
            names_bytes = read_guest_mem(memory.data(&caller), names_ptr, names_len)?;
            let state = caller.data();
            db = state.db.clone();
            repo = state.repo.clone();
        }
        let gateway = db.ok_or_else(|| no_gateway("db_touch_fields"))?;

        match gateway.touch_fields(&repo, &names_bytes).await {
            Ok(payload) => write_out_buf(&mut caller, out_ptr, out_cap, &payload),
            Err(e) => write_out_buf(
                &mut caller,
                out_ptr,
                out_cap,
                &wire_fault_reply(dictionary_fault_code(&e)),
            ),
        }
    })
}

/// Host implementation of `db_refresh(since, out_ptr, out_cap) -> i64`.
///
/// Encoded snapshot entries with id > `since` from the live dictionary; a
/// negative `since` (a guest bug — the watermark is u64 in an i64 cell)
/// folds to the flat InvalidRequest (0) fault reply.
pub(in crate::wasm) fn host_db_refresh(
    mut caller: wasmtime::Caller<'_, HostState>,
    (since, out_ptr, out_cap): (i64, i32, i32),
) -> Box<dyn std::future::Future<Output = Result<i64, wasmtime::Error>> + Send + '_> {
    Box::new(async move {
        let db = caller.data().db.clone();
        let repo = caller.data().repo.clone();
        let gateway = db.ok_or_else(|| no_gateway("db_refresh"))?;

        let Ok(since) = u64::try_from(since) else {
            return write_out_buf(&mut caller, out_ptr, out_cap, &wire_fault_reply(0));
        };
        match gateway.refresh(&repo, since).await {
            Ok(payload) => write_out_buf(&mut caller, out_ptr, out_cap, &payload),
            Err(e) => write_out_buf(
                &mut caller,
                out_ptr,
                out_cap,
                &wire_fault_reply(dictionary_fault_code(&e)),
            ),
        }
    })
}
