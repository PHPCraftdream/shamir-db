//! Shared field-dictionary scope support for the numeric field-ID wire.
//!
//! Tests that seed documents or build textual filters/lowerings through the
//! query builder must lower every field spelling through the repo's
//! published dictionary AND stamp the batch with the repo's
//! dictionary-incarnation scope (`Batch::build` copies only the explicit
//! `scopes(...)`; without the `ScopeTable { repo, incarnation }` entry the
//! engine refuses the op with `unknown_repo_scope`).

use std::collections::HashMap;
use std::rc::Rc;

use shamir_db::ShamirDb;
use shamir_query_builder::dict::{FieldResolver, LocalFieldDictionary};
use shamir_query_types::read::{FieldId, QueryRecord, ScopeTable};
use shamir_query_types::write::DVal;

/// The dictionary resolver and the wire scope for one repo, built together:
/// every op built with `resolver` must run in a batch carrying `scope`,
/// otherwise admission refuses with `unknown_repo_scope`.
pub struct RepoScope {
    pub resolver: Rc<dyn FieldResolver>,
    pub scope: ScopeTable,
    /// Field id for every spelling passed to `field_scope`; used to read
    /// numeric reply rows (`Full`/`Projection`/`Result`) by field id.
    pub ids: HashMap<String, FieldId>,
}

impl RepoScope {
    /// Field id for a spelling registered by `field_scope`. Panics on an
    /// unregistered spelling: a fixture reading a field it never registered
    /// is a broken fixture.
    pub fn field_id(&self, field: &str) -> FieldId {
        self.ids
            .get(field)
            .copied()
            .unwrap_or_else(|| panic!("fixture scope has no field id for {field:?}"))
    }
}

/// Touch `fields` in the `db`/`repo` interner and build the matching
/// resolver + `ScopeTable`. The scope's wire repo name is `repo` itself —
/// pass the same repo string the batch's ops reference. Panics on failure:
/// a fixture that cannot register its own fields is a broken fixture.
pub async fn field_scope(
    shamir: &ShamirDb,
    db_name: &str,
    repo: &str,
    fields: &[&str],
) -> RepoScope {
    let db = shamir
        .get_db(db_name)
        .unwrap_or_else(|| panic!("fixture db {db_name} not found"));
    let repo_instance = db
        .get_repo(repo)
        .unwrap_or_else(|| panic!("fixture repo {db_name}.{repo} not found"));
    let permit = repo_instance
        .write_domain()
        .admit()
        .await
        .unwrap_or_else(|e| panic!("fixture write admission: {e}"));
    let fence = repo_instance
        .dictionary_incarnation_admitted(&permit)
        .await
        .unwrap_or_else(|e| panic!("fixture dictionary fence: {e}"));
    let mgr = repo_instance
        .repo_interner()
        .await
        .unwrap_or_else(|e| panic!("fixture interner manager: {e}"));
    let interner = mgr
        .get()
        .await
        .unwrap_or_else(|e| panic!("fixture interner: {e}"));
    let mut dict = LocalFieldDictionary::new();
    let mut ids = HashMap::new();
    for field in fields {
        let key = interner
            .touch_ind(field)
            .unwrap_or_else(|e| panic!("fixture interner touch {field:?}: {e}"))
            .into_key();
        let id = FieldId::new(key.id()).expect("fixture interner issued a zero id");
        dict.touch(field, id)
            .expect("fixture dictionary touch failed");
        ids.insert((*field).to_string(), id);
    }
    RepoScope {
        resolver: Rc::new(dict),
        scope: ScopeTable {
            repo: repo.to_string(),
            incarnation: fence.incarnation.to_vec(),
        },
        ids,
    }
}

// ---------------------------------------------------------------------------
// Numeric reply-row accessors (field-id keyed reads)
// ---------------------------------------------------------------------------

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
