use serde::ser::{SerializeStruct, Serializer};

pub(crate) fn indexed_struct_field_count(fields: &[(&'static str, bool)]) -> usize {
    fields.iter().filter(|(_, included)| *included).count()
}

pub(crate) fn serialize_indexed_struct<S, F>(
    serializer: S,
    name: &'static str,
    fields: &[(&'static str, bool)],
    mut serialize_field: F,
) -> Result<S::Ok, S::Error>
where
    S: Serializer,
    F: FnMut(&mut S::SerializeStruct, usize) -> Result<(), S::Error>,
{
    let mut state = serializer.serialize_struct(name, indexed_struct_field_count(fields))?;
    for (index, (field, included)) in fields.iter().enumerate() {
        if *included {
            serialize_field(&mut state, index)?;
        } else {
            state.skip_field(field)?;
        }
    }
    state.end()
}
