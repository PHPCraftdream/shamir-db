//! Shared field-dictionary scope support for the numeric field-ID wire.
//!
//! Tests that seed documents or build textual filters/lowerings through the
//! query builder must lower every field spelling through the repo's
//! published dictionary AND stamp the batch with the repo's
//! dictionary-incarnation scope (`Batch::build` copies only the explicit
//! `scopes(...)`; without the `ScopeTable { repo, incarnation }` entry the
//! engine refuses the op with `unknown_repo_scope`).

use std::rc::Rc;

use shamir_db::ShamirDb;
use shamir_query_builder::dict::{FieldResolver, LocalFieldDictionary};
use shamir_query_builder::write::{doc, Doc};
use shamir_query_types::read::{FieldId, ScopeTable};
use shamir_types::types::value::QueryValue;

/// The dictionary resolver and the wire scope for one repo, built together:
/// every op built with `resolver` must run in a batch carrying `scope`,
/// otherwise admission refuses with `unknown_repo_scope`.
pub struct RepoScope {
    pub resolver: Rc<dyn FieldResolver>,
    pub scope: ScopeTable,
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
    for field in fields {
        let key = interner
            .touch_ind(field)
            .unwrap_or_else(|e| panic!("fixture interner touch {field:?}: {e}"))
            .into_key();
        let id = FieldId::new(key.id()).expect("fixture interner issued a zero id");
        dict.touch(field, id)
            .expect("fixture dictionary touch failed");
    }
    RepoScope {
        resolver: Rc::new(dict),
        scope: ScopeTable {
            repo: repo.to_string(),
            incarnation: fence.incarnation.to_vec(),
        },
    }
}

/// The textual field names of a record map (FK1: lowered through the repo
/// dictionary before insertion).
pub fn record_field_names(record: &QueryValue) -> Vec<&str> {
    match record {
        QueryValue::Map(entries) => entries.iter().map(|(k, _)| k.as_str()).collect(),
        _ => panic!("insert row payload must be a map"),
    }
}

/// Lower a record map into a builder [`Doc`] (textual keys resolved at
/// `build` time through the scope).
pub fn record_doc(record: &QueryValue) -> Doc {
    let mut d = doc();
    if let QueryValue::Map(entries) = record {
        for (k, v) in entries {
            d = d.set(k, v.clone()).unwrap();
        }
    }
    d
}
