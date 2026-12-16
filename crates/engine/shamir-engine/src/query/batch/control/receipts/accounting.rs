use crate::query::batch::{BatchError, ExecScope, QueryEntry};
use crate::query::read::{QueryRecord, QueryResult, QueryStats};
use crate::query::write::WriteResult;
use num_bigint::Sign;
use shamir_query_types::batch::TransactionInfo;
use shamir_query_types::read::{FieldId, OpSlot};
use shamir_query_types::write::DVal;
use shamir_types::core::interner::Interner;
use shamir_types::types::common::TMap;
use shamir_types::types::value::QueryValue;

const CREATED_META_KEY: &str = "_created";

/// Exact `BigInt` -> `DVal` integer conversion: `Int` when it fits `i64`,
/// `Uint` when positive and above `i64::MAX` but within `u64::MAX`.
fn dval_from_bigint(big: num_bigint::BigInt) -> Result<DVal, String> {
    let sign = big.sign();
    if sign == Sign::NoSign {
        return Ok(DVal::Int(0));
    }
    let mut digits = big.iter_u64_digits();
    let lo = digits.next().unwrap_or(0);
    match (sign, digits.next()) {
        (Sign::Plus, None) => {
            if lo <= i64::MAX as u64 {
                Ok(DVal::Int(lo as i64))
            } else {
                Ok(DVal::Uint(lo))
            }
        }
        (Sign::Minus, None) => {
            if lo <= (i64::MAX as u64) + 1 {
                Ok(DVal::Int((lo as i64).wrapping_neg()))
            } else {
                Err(format!(
                    "big integer {big} does not fit an exact integer DVal"
                ))
            }
        }
        _ => Err(format!(
            "big integer {big} does not fit an exact integer DVal"
        )),
    }
}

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
                let ind = match interner.get_ind(&key) {
                    Some(ind) => ind,
                    // SET writes always attach `_created` bool metadata to the
                    // result fields; it may be unregistered, so a missing
                    // lookup for exactly this key is skipped after commit
                    // instead of failing the receipt conversion.
                    None if key == CREATED_META_KEY => continue,
                    None => return Err(format!("unknown field '{key}'")),
                };
                let id = FieldId::new(ind.id())
                    .ok_or_else(|| format!("invalid field id for '{key}'"))?;
                let dv = dval_from_query_value(item, interner)?;
                out.insert(id, dv);
            }
            DVal::Map(out)
        }
        QueryValue::Big(big) => dval_from_bigint(big)?,
        QueryValue::Dec(_) | QueryValue::Set(_) => {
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
