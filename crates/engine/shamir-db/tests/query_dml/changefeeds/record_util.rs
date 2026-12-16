//! Record-map helpers for the numeric field-ID wire (FK1).
//!
//! Split from `scope_util` so binaries that only need the resolver/scope
//! fixture do not carry unused items (each `#[path]` include compiles its
//! own copy and dead code is a hard error under `-D warnings`).

use shamir_query_builder::write::{doc, Doc};
use shamir_types::types::value::QueryValue;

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
