pub(super) fn edit_value(text: &str, path: &str, value: &ktav::Value) -> String {
    ktav::edit::edit_value(text, path, value)
        .unwrap_or_else(|error| panic!("failed to edit ktav setting {path:?}: {error:?}"))
}

pub(super) fn insert_value(text: &str, path: &str, value: &ktav::Value) -> String {
    ktav::edit::insert_value(text, path, value)
        .unwrap_or_else(|error| panic!("failed to insert ktav setting {path:?}: {error:?}"))
}

pub(super) fn remove_value(text: &str, path: &str) -> String {
    ktav::edit::remove_value(text, path)
        .unwrap_or_else(|error| panic!("failed to remove ktav setting {path:?}: {error:?}"))
}

pub(super) fn rename_key(text: &str, path: &str, new_key: &str) -> String {
    ktav::edit::rename_key(text, path, new_key)
        .unwrap_or_else(|error| panic!("failed to rename ktav setting {path:?}: {error:?}"))
}
