//! What earlier versions may have stored in a schema, reported at start.

use shamir_types::core::interner::{Interner, InternerKey};
use shamir_types::types::value::QueryValue;

fn holds_null(member: &QueryValue) -> bool {
    match member {
        QueryValue::Null => true,
        QueryValue::List(items) => items.iter().any(holds_null),
        QueryValue::Map(members) => members.values().any(holds_null),
        _ => false,
    }
}

/// The dotted paths of the stored rules whose `one_of` holds a null. Servers
/// before the refusal of lossy literals stored a map member as null.
pub(crate) fn null_member_paths(schema: &QueryValue, interner: &Interner) -> Vec<String> {
    let spelled = |id: &QueryValue| {
        id.as_i64()
            .and_then(|id| interner.get_str(&InternerKey::new(id as u64)))
    };
    let Some(rules) = schema.as_array() else {
        return Vec::new();
    };
    rules
        .iter()
        .filter(|rule| {
            rule.get("one_of")
                .and_then(QueryValue::as_array)
                .is_some_and(|members| members.iter().any(holds_null))
        })
        .map(|rule| {
            let segments = rule.get("path").and_then(QueryValue::as_array);
            segments
                .into_iter()
                .flatten()
                .map(|id| spelled(id).map_or_else(|| format!("{id:?}"), |name| name.to_string()))
                .collect::<Vec<_>>()
                .join(".")
        })
        .collect()
}
