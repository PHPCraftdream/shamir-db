//! Private helpers shared by the positional session frame codecs.

use crate::common::error::{Error, Result};
use crate::common::messages::wire::RepoDictionarySnapshot;
use crate::common::msgpack_extent;

/// Encode one positional array frame.
pub(super) fn encode_fields(fields: &[rmpv::Value]) -> Result<Vec<u8>> {
    rmp_serde::to_vec(&rmpv::Value::Array(fields.to_vec()))
        .map_err(|e| Error::Encoding(format!("session frame encode: {e}")))
}

/// Decode a full buffer into exactly `expected_len` array elements.
///
/// Requires one complete MessagePack value with no trailing bytes.
pub(super) fn decode_fields(
    buf: &[u8],
    context: &str,
    expected_len: usize,
) -> Result<Vec<rmpv::Value>> {
    match msgpack_extent::scan(buf) {
        Some(len) if len == buf.len() => {}
        Some(_) => {
            return Err(Error::Encoding(format!(
                "{context}: trailing bytes after the frame value"
            )))
        }
        None => {
            return Err(Error::Encoding(format!(
                "{context}: malformed, truncated, oversized or over-deep msgpack"
            )))
        }
    }
    let value: rmpv::Value =
        rmp_serde::from_slice(buf).map_err(|e| Error::Encoding(format!("{context}: {e}")))?;
    let fields = value
        .as_array()
        .ok_or_else(|| Error::Encoding(format!("{context}: expected a positional array")))?;
    if fields.len() != expected_len {
        return Err(Error::Encoding(format!(
            "{context}: expected {expected_len} elements, found {}",
            fields.len()
        )));
    }
    Ok(fields.clone())
}

/// Check that the first element is exactly `tag`.
pub(super) fn expect_tag(fields: &[rmpv::Value], tag: u8, context: &str) -> Result<()> {
    if fields.first().and_then(rmpv::Value::as_u64) == Some(u64::from(tag)) {
        Ok(())
    } else {
        Err(Error::Encoding(format!("{context}: wrong frame tag")))
    }
}

/// Read one unsigned integer fitting `u8`.
pub(super) fn field_u8(value: &rmpv::Value, context: &str, field: &str) -> Result<u8> {
    let raw = field_u64(value, context, field)?;
    u8::try_from(raw).map_err(|_| Error::Encoding(format!("{context}: {field} out of u8 range")))
}

/// Read one unsigned 64-bit integer (negative values are rejected).
pub(super) fn field_u64(value: &rmpv::Value, context: &str, field: &str) -> Result<u64> {
    value.as_u64().ok_or_else(|| {
        Error::Encoding(format!("{context}: {field} must be a non-negative integer"))
    })
}

/// Read one string field.
pub(super) fn field_str(value: &rmpv::Value, context: &str, field: &str) -> Result<String> {
    value
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| Error::Encoding(format!("{context}: {field} must be a string")))
}

/// Read one optional string field (`nil` or a string).
pub(super) fn field_opt_str(
    value: &rmpv::Value,
    context: &str,
    field: &str,
) -> Result<Option<String>> {
    match value {
        rmpv::Value::Nil => Ok(None),
        other => field_str(other, context, field).map(Some),
    }
}

/// Read one MessagePack bin field.
pub(super) fn field_bin(value: &rmpv::Value, context: &str, field: &str) -> Result<Vec<u8>> {
    match value {
        rmpv::Value::Binary(bytes) => Ok(bytes.clone()),
        _ => Err(Error::Encoding(format!("{context}: {field} must be bin"))),
    }
}

/// Read one bin field of exactly `N` bytes.
pub(super) fn field_bin_exact<const N: usize>(
    value: &rmpv::Value,
    context: &str,
    field: &str,
) -> Result<[u8; N]> {
    let bytes = field_bin(value, context, field)?;
    bytes
        .try_into()
        .map_err(|_| Error::Encoding(format!("{context}: {field} must be {N} bytes")))
}

/// Encode a dictionary-snapshot list as one positional array value.
pub(super) fn dictionaries_to_value(
    snaps: &[RepoDictionarySnapshot],
    context: &str,
) -> Result<rmpv::Value> {
    let mut items = Vec::with_capacity(snaps.len());
    for snap in snaps {
        items.push(
            rmpv::ext::to_value(snap)
                .map_err(|e| Error::Encoding(format!("{context}: dictionary encode: {e}")))?,
        );
    }
    Ok(rmpv::Value::Array(items))
}

/// Decode a dictionary-snapshot list from one positional array value.
pub(super) fn parse_dictionaries(
    value: &rmpv::Value,
    context: &str,
) -> Result<Vec<RepoDictionarySnapshot>> {
    let items = value
        .as_array()
        .ok_or_else(|| Error::Encoding(format!("{context}: dictionaries must be an array")))?;
    let mut snaps = Vec::with_capacity(items.len());
    for item in items {
        if item.as_map().is_none() {
            return Err(Error::Encoding(format!(
                "{context}: dictionary snapshot must be a map"
            )));
        }
        snaps.push(
            rmpv::ext::from_value::<RepoDictionarySnapshot>(item.clone())
                .map_err(|e| Error::Encoding(format!("{context}: dictionary decode: {e}")))?,
        );
    }
    Ok(snaps)
}
