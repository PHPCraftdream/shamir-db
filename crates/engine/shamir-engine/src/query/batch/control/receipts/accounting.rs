use crate::query::batch::{BatchError, ExecScope, QueryEntry};
use crate::query::read::{QueryRecord, QueryResult, QueryStats};
use crate::query::write::WriteResult;
use shamir_query_types::batch::{ResultEncoding, TransactionInfo};
use shamir_query_types::read::{FieldId, OpSlot};
use shamir_query_types::write::DVal;
use shamir_types::core::interner::Interner;
use shamir_types::types::common::TMap;
use shamir_types::types::value::QueryValue;

fn dval_from_query_value(value: QueryValue, interner: &Interner) -> Result<DVal, String> {
    let out = match value {
        QueryValue::Null => DVal::Null,
        QueryValue::Bool(v) => DVal::Bool(v),
        QueryValue::Int(v) => DVal::Int(v),
        QueryValue::F64(v) => DVal::Float(v),
        QueryValue::Str(v) => DVal::String(v),
        QueryValue::Bin(v) => DVal::Binary(v),
        QueryValue::List(items) => DVal::Array(
            items
                .into_iter()
                .map(|item| dval_from_query_value(item, interner))
                .collect::<Result<Vec<_>, _>>()?,
        ),
        QueryValue::Map(map) => {
            let mut out = TMap::default();
            for (key, item) in map {
                let ind = interner
                    .get_ind(&key)
                    .ok_or_else(|| format!("unknown field '{key}'"))?;
                let id = FieldId::new(ind.id())
                    .ok_or_else(|| format!("invalid field id for '{key}'"))?;
                let dv = dval_from_query_value(item, interner)?;
                out.insert(id, dv);
            }
            DVal::Map(out)
        }
        QueryValue::Dec(_) | QueryValue::Big(_) | QueryValue::Set(_) => {
            return Err(format!(
                "unsupported query value variant for numeric row carrier: {:?}",
                value
            ));
        }
    };
    Ok(out)
}

/// Preserve row encoding while attaching receipts without a second row map.
pub(in crate::query::batch) fn write_result_to_query_result_with_encoding(
    wr: WriteResult,
    _encoding: ResultEncoding,
    interner: &Interner,
) -> Result<QueryResult, BatchError> {
    let records = wr
        .records
        .into_iter()
        .map(|rec| {
            let dval = dval_from_query_value(rec.fields, interner).map_err(|message| {
                BatchError::QueryError {
                    alias: "write_result_to_query_result_with_encoding".to_string(),
                    message,
                    code: None,
                }
            })?;
            Ok(match dval {
                dv @ DVal::Map(_) => QueryRecord::dml_output(dv, rec.id).map_err(|message| {
                    BatchError::QueryError {
                        alias: "write_result_to_query_result_with_encoding".to_string(),
                        message,
                        code: None,
                    }
                })?,
                dv => QueryRecord::Result(dv, rec.id),
            })
        })
        .collect::<Result<Vec<_>, BatchError>>()?;
    Ok(QueryResult::with_stats(
        records,
        QueryStats {
            index_used: None,
            records_scanned: wr.affected,
            records_returned: wr.affected,
            execution_time_us: wr.execution_time_us,
        },
    ))
}

/// Reserve nested receipt shells before the commit decision, never turn a
/// known publication into a resource-limit error while attaching metadata.
pub(in crate::query::batch) fn reserve(
    results: &TMap<OpSlot, QueryResult>,
    queries: &TMap<OpSlot, QueryEntry>,
    depth: usize,
    scope: &ExecScope,
) -> Result<(), BatchError> {
    if depth > 0 && scope.enforce_result_size() {
        for (alias, result) in results {
            if !result.skipped && queries.get(alias).is_some_and(|entry| entry.op.is_write()) {
                scope.charge_bytes(1024)?;
            }
        }
    }
    Ok(())
}

pub(in crate::query::batch) fn receipt_size(receipt: &TransactionInfo) -> u64 {
    512u64
        .saturating_add(8)
        .saturating_add(receipt.error.as_ref().map_or(0, |_| 16))
        .saturating_add(receipt.reason.as_ref().map_or(0, |_| 16))
}
