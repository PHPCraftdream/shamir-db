use shamir_types::types::value::QueryValue;

/// The textual field names of a record map (FK1: lowered through the repo
/// dictionary before insertion).
pub fn record_field_names(record: &QueryValue) -> Vec<&str> {
    match record {
        QueryValue::Map(entries) => entries.iter().map(|(k, _)| k.as_str()).collect(),
        _ => panic!("insert row payload must be a map"),
    }
}
