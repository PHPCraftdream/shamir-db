use std::cell::Cell;

use serde::{de::DeserializeOwned, Serialize};

use super::{indexed_keys::IndexedKeys, strict_ids::StrictIdsError};

thread_local! {
    static WIRE_MODE: Cell<bool> = const { Cell::new(false) };
}

struct WireModeGuard {
    previous: bool,
}

impl WireModeGuard {
    fn install() -> Self {
        let previous = WIRE_MODE.with(|mode| mode.replace(true));
        Self { previous }
    }
}

impl Drop for WireModeGuard {
    fn drop(&mut self) {
        WIRE_MODE.with(|mode| mode.set(self.previous));
    }
}

pub fn is_wire_mode() -> bool {
    WIRE_MODE.with(Cell::get)
}

pub fn wire_encode<T: Serialize + ?Sized>(value: &T) -> Result<Vec<u8>, rmp_serde::encode::Error> {
    let _guard = WireModeGuard::install();
    let mut serializer = rmp_serde::Serializer::new(Vec::new());
    value.serialize(IndexedKeys(&mut serializer))?;
    Ok(serializer.into_inner())
}

pub fn wire_decode<T: DeserializeOwned>(
    bytes: &[u8],
) -> Result<T, StrictIdsError<rmp_serde::decode::Error>> {
    let _guard = WireModeGuard::install();
    super::strict_ids::decode(bytes).map_err(|error| match error {
        StrictIdsError::Decode(rmp_serde::decode::Error::Syntax(message))
            if message.contains("EXTERNAL_ENUM_INVALID_IDENTIFIER")
                || message.contains("EXTERNAL_ENUM_UNKNOWN_IDENTIFIER") =>
        {
            StrictIdsError::InvalidIdentifier
        }
        StrictIdsError::Decode(rmp_serde::decode::Error::Syntax(message))
            if message.contains("EXTERNAL_ENUM_MULTIPLE_ENTRIES") =>
        {
            StrictIdsError::MultipleEntries
        }
        StrictIdsError::Decode(rmp_serde::decode::Error::Syntax(message))
            if message.contains("EXTERNAL_ENUM_INVALID_SHAPE") =>
        {
            StrictIdsError::InvalidShape
        }
        error => error,
    })
}
