//! Id-keyed values to name-keyed [`QueryValue`]s: `DVal` trees and the
//! id-keyed storage bytes of a record.

use std::cell::Cell;
use std::collections::BTreeSet;

use serde::Deserialize;
use shamir_collections::TMap;
use shamir_query_types::read::FieldId;
use shamir_query_types::write::DVal;
use shamir_types::codecs::interned::record_view_deintern_with;
use shamir_types::record_view::{RecordValue, RecordView};
use shamir_types::types::value::{InnerValue, QueryValue};

use crate::error::ClientError;
#[cfg(test)]
use crate::interner_cache::FieldMap;

/// `(scope slot, field id)` -> spelling; `None` slot = the producing repo.
pub(super) type Lookup<'a> = dyn Fn(Option<u64>, u64) -> Option<String> + 'a;

/// An id-keyed map with its keys spelled, or the first id `lookup` misses.
pub(super) fn dval_map(
    fields: &TMap<FieldId, DVal>,
    lookup: &Lookup<'_>,
) -> Result<TMap<String, QueryValue>, u64> {
    let mut map = shamir_collections::new_map();
    for (id, value) in fields {
        let key = lookup(None, id.get()).ok_or(id.get())?;
        map.insert(key, dval_to_value(value, lookup)?);
    }
    Ok(map)
}

/// Convert a `DVal` operand tree into its `QueryValue` view. A reflective key
/// becomes its spelling; an executable node carries no literal and is `Null`.
pub(super) fn dval_to_value(dval: &DVal, lookup: &Lookup<'_>) -> Result<QueryValue, u64> {
    Ok(match dval {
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
                .map(|item| dval_to_value(item, lookup))
                .collect::<Result<Vec<QueryValue>, u64>>()?,
        ),
        DVal::Map(fields) => QueryValue::Map(dval_map(fields, lookup)?),
        DVal::ReflectiveKey { scope, field } => {
            QueryValue::Str(lookup(Some(*scope), field.get()).ok_or(field.get())?)
        }
        DVal::Executable(_) => QueryValue::Null,
    })
}

/// Outcome of de-interning one id-keyed record.
pub(super) enum RowDeintern {
    Resolved(QueryValue),
    Missing(u64),
}

/// De-intern one id-keyed record, reporting the first unknown field id instead
/// of failing so the caller can refresh the dictionary once and retry.
pub(super) fn deintern_id_bytes_row(
    bytes: &[u8],
    name_of: &dyn Fn(u64) -> Option<String>,
) -> Result<RowDeintern, ClientError> {
    let view = validated_row_view(bytes)?;
    let missing = Cell::new(None);
    let resolver = |id: u64| match name_of(id) {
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
pub(crate) fn try_deintern_map(
    bytes: &[u8],
    field_map: &FieldMap,
) -> Result<Option<QueryValue>, ClientError> {
    match deintern_id_bytes_row(bytes, &|id| field_map.name_of(id))? {
        RowDeintern::Resolved(value) => Ok(Some(value)),
        RowDeintern::Missing(_) => Ok(None),
    }
}

#[cfg(test)]
pub(crate) fn dval_row_map(
    fields: &TMap<FieldId, DVal>,
    field_map: &FieldMap,
) -> Result<QueryValue, u64> {
    dval_map(fields, &|_, id| field_map.name_of(id)).map(QueryValue::Map)
}
