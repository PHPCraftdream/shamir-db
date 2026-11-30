use std::cell::Cell;
use std::io::Cursor;

use serde::{de::DeserializeOwned, Deserialize, Serialize};

use super::{
    external_enum::{
        EXTERNAL_ENUM_INVALID_IDENTIFIER, EXTERNAL_ENUM_INVALID_SHAPE,
        EXTERNAL_ENUM_MULTIPLE_ENTRIES,
    },
    indexed_keys::IndexedKeys,
    strict_ids::StrictIdsError,
};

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
    let mut deserializer = rmp_serde::Deserializer::new(Cursor::new(bytes));
    let value = T::deserialize(super::strict_ids::StrictIds::new(&mut deserializer))
        .map_err(StrictIdsError::Decode)
        .map_err(map_decode_error)?;
    if deserializer.position() != bytes.len() as u64 {
        return Err(StrictIdsError::Decode(rmp_serde::decode::Error::Syntax(
            "trailing bytes after MessagePack value".to_owned(),
        )));
    }
    Ok(value)
}

fn map_decode_error(
    error: StrictIdsError<rmp_serde::decode::Error>,
) -> StrictIdsError<rmp_serde::decode::Error> {
    match error {
        StrictIdsError::Decode(rmp_serde::decode::Error::Syntax(message))
            if message == EXTERNAL_ENUM_INVALID_IDENTIFIER
                || matches!(
                    message.as_str(),
                    "StrictIds: identifier rejected: signed marker"
                        | "StrictIds: identifier rejected: string"
                        | "StrictIds: identifier rejected: bytes"
                        | "StrictIds: identifier rejected: string enum tag"
                ) =>
        {
            StrictIdsError::InvalidIdentifier
        }
        StrictIdsError::Decode(rmp_serde::decode::Error::Syntax(message))
            if message == "StrictIds: positional struct rejected"
                || message == "StrictIds: positional struct variant rejected" =>
        {
            StrictIdsError::PositionalStruct
        }
        StrictIdsError::Decode(rmp_serde::decode::Error::Syntax(message))
            if message == EXTERNAL_ENUM_MULTIPLE_ENTRIES =>
        {
            StrictIdsError::MultipleEntries
        }
        StrictIdsError::Decode(rmp_serde::decode::Error::Syntax(message))
            if message == EXTERNAL_ENUM_INVALID_SHAPE =>
        {
            StrictIdsError::InvalidShape
        }
        error => error,
    }
}
