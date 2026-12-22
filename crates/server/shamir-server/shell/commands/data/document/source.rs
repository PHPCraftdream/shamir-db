//! Reading one document, bounded.

use std::fs::File;
use std::io::Read;

use serde::de::DeserializeOwned;

use crate::shell::commands::manage::Refusal;

/// Largest accepted document or module file.
const MAX_DOCUMENT_BYTES: usize = 16 * 1024 * 1024;

pub(in crate::shell) fn read_bounded(reader: &mut dyn Read) -> Result<Vec<u8>, Refusal> {
    let mut bytes = Vec::new();
    Read::take(reader, MAX_DOCUMENT_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| Refusal::document(format!("cannot read it: {error}")))?;
    if bytes.len() > MAX_DOCUMENT_BYTES {
        return Err(Refusal::document("it is larger than 16 MiB"));
    }
    Ok(bytes)
}

pub(in crate::shell) fn read_file(path: &str) -> Result<Vec<u8>, Refusal> {
    let mut file =
        File::open(path).map_err(|error| Refusal::document(format!("cannot open it: {error}")))?;
    read_bounded(&mut file)
}

pub(in crate::shell) fn parse<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, Refusal> {
    serde_json::from_slice(bytes).map_err(|error| Refusal::document(error.to_string()))
}
