//! Numeric reply-row accessors (field-id keyed reads) for the integration
//! tests that read `QueryRecord::Full` rows. A separate module so binaries
//! that only need `scope_util::field_scope` carry no unused helpers.

use shamir_query_builder::dict::FieldResolver;
use shamir_query_types::read::{FieldId, QueryRecord};
use shamir_query_types::write::DVal;

use crate::scope_util::RepoScope;

/// Field id of a spelling registered in the repo scope's dictionary. Panics
/// on an unregistered spelling: a fixture reading a field it never
/// registered is a broken fixture.
pub trait ScopeFieldIds {
    fn field_id(&self, field: &str) -> FieldId;
}

impl ScopeFieldIds for RepoScope {
    fn field_id(&self, field: &str) -> FieldId {
        self.resolver
            .field(field)
            .unwrap_or_else(|e| panic!("fixture scope has no field id for {field:?}: {e:?}"))
    }
}

/// Borrow a field from a numeric reply row. `Full` rows carry a `DVal` map
/// keyed by `FieldId`; `Result` rows carry a single non-map value with no
/// field to address.
pub fn row_field(record: &QueryRecord, field: FieldId) -> Option<&DVal> {
    match record {
        QueryRecord::Full(DVal::Map(map), _) => map.get(&field),
        _ => None,
    }
}

/// Read a string field from a numeric reply row by field id.
pub fn row_get_str(record: &QueryRecord, field: FieldId) -> Option<&str> {
    match row_field(record, field) {
        Some(DVal::String(value)) => Some(value.as_str()),
        _ => None,
    }
}

/// Read a signed integer field from a numeric reply row by field id.
pub fn row_get_i64(record: &QueryRecord, field: FieldId) -> Option<i64> {
    match row_field(record, field) {
        Some(DVal::Int(value)) => Some(*value),
        _ => None,
    }
}

/// Read an unsigned integer field from a numeric reply row by field id.
pub fn row_get_u64(record: &QueryRecord, field: FieldId) -> Option<u64> {
    match row_field(record, field) {
        Some(DVal::Int(value)) if *value >= 0 => Some(*value as u64),
        Some(DVal::Uint(value)) => Some(*value),
        _ => None,
    }
}

/// Read a boolean field from a numeric reply row by field id.
pub fn row_get_bool(record: &QueryRecord, field: FieldId) -> Option<bool> {
    match row_field(record, field) {
        Some(DVal::Bool(value)) => Some(*value),
        _ => None,
    }
}
