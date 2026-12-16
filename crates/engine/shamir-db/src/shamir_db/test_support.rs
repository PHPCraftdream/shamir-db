//! Test-only field-dictionary support for the numeric field-ID wire (FK1).
//!
//! Tests that seed documents or build textual filters through the query
//! builder must lower every field spelling through the repo's published
//! dictionary. This module touches the repo interner (the same registry the
//! `InternerTouch` batch op drives in production) and returns a
//! [`LocalFieldDictionary`] scope carrying exactly those ids — minting is
//! legitimate here because a test fixture registering its own schema fields
//! is the in-process equivalent of the server-side first registration.

use crate::ShamirDb;
use shamir_query_builder::dict::{FieldResolver, LocalFieldDictionary};
use shamir_query_types::read::FieldId;
use std::rc::Rc;

/// Touch `fields` in the `db`/`repo` interner and return a resolver scope
/// that lowers exactly those spellings. Panics on interner/lookup failure:
/// a fixture that cannot register its own fields is a broken fixture.
#[cfg(test)]
pub(crate) async fn field_scope(
    shamir: &ShamirDb,
    db_name: &str,
    repo: &str,
    fields: &[&str],
) -> Rc<dyn FieldResolver> {
    let db = shamir
        .get_db(db_name)
        .unwrap_or_else(|| panic!("fixture db {db_name} not found"));
    let repo_instance = db
        .get_repo(repo)
        .unwrap_or_else(|| panic!("fixture repo {db_name}.{repo} not found"));
    let mgr = repo_instance
        .repo_interner()
        .await
        .expect("fixture interner manager");
    let interner = mgr.get().await.expect("fixture interner");
    let mut dict = LocalFieldDictionary::new();
    for field in fields {
        let key = interner
            .touch_ind(field)
            .unwrap_or_else(|e| panic!("fixture interner touch {field:?}: {e}"));
        let id = FieldId::new(key.id()).expect("fixture interner issued a zero id");
        dict.touch(field, id)
            .expect("fixture dictionary touch failed");
    }
    Rc::new(dict)
}
