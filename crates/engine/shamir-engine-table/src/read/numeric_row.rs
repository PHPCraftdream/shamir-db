//! Numeric (field-id / output-slot keyed) read-row emission helpers.
//!
//! The engine-table read producers emit [`QueryRecord`] rows. Under the
//! wire producer contract rows are numeric: `Full` (tag 22, `DVal` map +
//! record id) for SELECT * / DML output, `Projection` (tag 23,
//! slot-keyed) for plain and aggregate projections, and `Result` (tag 24,
//! non-map `DVal`) for non-map stored rows. The in-process local contract
//! keeps the historical name-keyed `Direct` rows (owner decision pending
//! on a full in-process cutover).

use shamir_collections::TMap;
use shamir_query_types::batch::ResultEncoding;
use shamir_query_types::read::{FieldId, FieldTarget, OutputSlot, QueryRecord, SelectItem};
use shamir_query_types::write::DVal;
use shamir_storage::error::{DbError, DbResult};
use shamir_types::core::interner::Interner;
use shamir_types::types::common::{new_map, new_map_wc};
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::QueryValue;

/// Row contract for a read execution path.
///
/// `LocalDirect` keeps the in-process name-keyed `Direct` row contract
/// (local streaming SELECT `*` and plain projections stay readable by the
/// engine's own consumers). `Numeric` emits the typed field-id/slot-keyed
/// rows required by the wire producer contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RowContract {
    LocalDirect,
    Numeric(ResultEncoding),
}

impl RowContract {
    /// `true` when rows must be numeric (typed field-id rows).
    pub(crate) fn is_numeric(self) -> bool {
        matches!(self, RowContract::Numeric(_))
    }
}

/// Convert a name-keyed `QueryValue` into an id-keyed `DVal`.
///
/// Map keys are field spellings resolved through `interner`; a key that is
/// not already registered fails closed (no dynamic interning on the read
/// path). `Dec`/`Big`/`Set` payloads have no `DVal` representation and fail
/// closed rather than lose precision or silently drop values.
pub(crate) fn query_value_to_dval(value: &QueryValue, interner: &Interner) -> DbResult<DVal> {
    match value {
        QueryValue::Null => Ok(DVal::Null),
        QueryValue::Bool(v) => Ok(DVal::Bool(*v)),
        QueryValue::Int(v) => Ok(DVal::Int(*v)),
        QueryValue::F64(v) => Ok(DVal::Float(*v)),
        QueryValue::Str(v) => Ok(DVal::String(v.clone())),
        QueryValue::Bin(v) => Ok(DVal::Binary(v.clone())),
        QueryValue::List(items) => items
            .iter()
            .map(|item| query_value_to_dval(item, interner))
            .collect::<DbResult<Vec<_>>>()
            .map(DVal::Array),
        QueryValue::Map(map) => {
            let mut out = new_map();
            for (key, inner) in map {
                let field_id = interner
                    .get_ind(key)
                    .and_then(|ind| FieldId::new(ind.id()))
                    .ok_or_else(|| {
                        DbError::Validation(format!(
                            "projected document field {key:?} is not registered in the current \
                             table's interner"
                        ))
                    })?;
                out.insert(field_id, query_value_to_dval(inner, interner)?);
            }
            Ok(DVal::Map(out))
        }
        other => Err(DbError::Validation(format!(
            "value cannot be represented as a numeric row element: {other:?}"
        ))),
    }
}

/// Build a typed non-map row: `Full` (tag 22) for a map, `Result` (tag 24)
/// for any other `DVal`.
pub(crate) fn typed_row(value: DVal, id: Option<RecordId>) -> DbResult<QueryRecord> {
    match value {
        DVal::Map(_) => Ok(QueryRecord::Full(value, id)),
        DVal::Executable(_) => Err(DbError::Validation(
            "executable operand cannot appear in a read row".to_owned(),
        )),
        _ => Ok(QueryRecord::Result(value, id)),
    }
}

/// Build a slot-keyed projection row from one select item's resolved
/// `QueryValue` (the shape the aggregate/explain producers already compute).
pub(crate) fn aggregate_slot_row_qv(
    slot: OutputSlot,
    value: &QueryValue,
    interner: &Interner,
) -> DbResult<QueryRecord> {
    let dval = query_value_to_dval(value, interner)?;
    Ok(QueryRecord::Projection(single_slot_map(slot, dval), None))
}

fn single_slot_map(slot: OutputSlot, value: DVal) -> TMap<OutputSlot, DVal> {
    let mut map = new_map_wc(1);
    map.insert(slot, value);
    map
}

/// Build an id-keyed read row from a projected name-keyed `QueryValue`,
/// keeping the record id in the row carrier (never a write-result row).
pub(crate) fn keyed_row(
    fields: &QueryValue,
    id: RecordId,
    interner: &Interner,
) -> DbResult<QueryRecord> {
    let dval = query_value_to_dval(fields, interner)?;
    Ok(QueryRecord::Full(dval, Some(id)))
}

/// Navigate a decoded `DVal` document along a field-id path.
///
/// Only map navigation is supported (an `IdPath` carries field ids, never
/// array indexes); a missing or non-map intermediate returns `None`, which
/// the caller maps to an absent slot.
pub(crate) fn navigate_dval_path<'a>(root: &'a DVal, path: &[FieldId]) -> Option<&'a DVal> {
    let mut current = root;
    for segment in path {
        current = match current {
            DVal::Map(map) => map.get(segment)?,
            _ => return None,
        };
    }
    Some(current)
}

/// Build a numeric projection row (`Projection`, tag 23) for the plain
/// field items of a select, navigating a decoded full `DVal` map.
///
/// A selected field absent on the row leaves its slot absent (§14); the
/// slot key is simply not inserted — the row is never demoted to a
/// name-keyed fallback. `None` means the select contains items this helper
/// does not project (aggregates, functions, expressions, output-slot
/// targets): the caller must produce the row itself or refuse.
pub(crate) fn field_projection_row(
    items: &[SelectItem],
    row: &DVal,
    id: RecordId,
) -> DbResult<Option<QueryRecord>> {
    let mut slots: Option<TMap<OutputSlot, DVal>> = None;
    for item in items {
        let SelectItem::Field { path, alias } = item else {
            return Ok(None);
        };
        let value = match path {
            FieldTarget::Source(path) => match navigate_dval_path(row, path.segments()) {
                Some(found) => found.clone(),
                None => continue, // absent slot: no key inserted
            },
            FieldTarget::RecordIdentity => DVal::String(id.to_string()),
            FieldTarget::Output(_) => return Ok(None),
        };
        slots.get_or_insert_with(|| new_map()).insert(*alias, value);
    }
    Ok(slots.map(|slots| QueryRecord::Projection(slots, Some(id))))
}
