//! The u64-exact raw buffer behind the named status-row decode.
//!
//! The named repository path classifies a row by its keys and then replays
//! it through the typed struct decode. Buffering through `QueryValue` is
//! NOT lossless for that replay: a `QueryValue` lowers an unsigned leaf
//! above `i64::MAX` to `Big`, and `Big` serializes as a DECIMAL STRING, so
//! the replay would feed `fixstr(19)` where the typed `u64` decoder needs
//! an exact uint64. [`RawRow`] captures every msgpack leaf exactly —
//! unsigned integers stay `Uint` — and its `Serialize` writes them back
//! byte-exactly, so the typed decode sees exactly what the peer sent.

use serde::de::{self, Deserializer, MapAccess, SeqAccess, Visitor};
use serde::ser::{SerializeMap, SerializeSeq};
use serde::{Deserialize, Serialize};

/// One raw named-mode leaf: msgpack-exact, no integer narrowing.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum RawRow {
    Null,
    Bool(bool),
    Int(i64),
    Uint(u64),
    F64(f64),
    Str(String),
    Bin(Vec<u8>),
    List(Vec<RawRow>),
    Map(Vec<(String, RawRow)>),
}

impl<'de> Deserialize<'de> for RawRow {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(RawRowVisitor)
    }
}

struct RawRowVisitor;

impl<'de> Visitor<'de> for RawRowVisitor {
    type Value = RawRow;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("any msgpack value (raw, u64-exact)")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut entries = Vec::with_capacity(map.size_hint().unwrap_or(0));
        while let Some(key) = map.next_key::<String>()? {
            let value = map.next_value::<RawRow>()?;
            entries.push((key, value));
        }
        Ok(RawRow::Map(entries))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        let mut items = Vec::new();
        while let Some(item) = seq.next_element::<RawRow>()? {
            items.push(item);
        }
        Ok(RawRow::List(items))
    }

    fn visit_bool<E: de::Error>(self, value: bool) -> Result<Self::Value, E> {
        Ok(RawRow::Bool(value))
    }

    fn visit_i64<E: de::Error>(self, value: i64) -> Result<Self::Value, E> {
        Ok(RawRow::Int(value))
    }

    fn visit_u64<E: de::Error>(self, value: u64) -> Result<Self::Value, E> {
        Ok(RawRow::Uint(value))
    }

    fn visit_f64<E: de::Error>(self, value: f64) -> Result<Self::Value, E> {
        Ok(RawRow::F64(value))
    }

    fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
        Ok(RawRow::Str(value.to_owned()))
    }

    fn visit_string<E: de::Error>(self, value: String) -> Result<Self::Value, E> {
        Ok(RawRow::Str(value))
    }

    fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
        Ok(RawRow::Null)
    }

    fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
        Ok(RawRow::Null)
    }

    fn visit_some<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        RawRow::deserialize(deserializer)
    }

    fn visit_bytes<E: de::Error>(self, value: &[u8]) -> Result<Self::Value, E> {
        Ok(RawRow::Bin(value.to_owned()))
    }

    fn visit_byte_buf<E: de::Error>(self, value: Vec<u8>) -> Result<Self::Value, E> {
        Ok(RawRow::Bin(value))
    }
}

impl Serialize for RawRow {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            RawRow::Null => serializer.serialize_unit(),
            RawRow::Bool(value) => serializer.serialize_bool(*value),
            RawRow::Int(value) => serializer.serialize_i64(*value),
            RawRow::Uint(value) => serializer.serialize_u64(*value),
            RawRow::F64(value) => serializer.serialize_f64(*value),
            RawRow::Str(value) => serializer.serialize_str(value),
            RawRow::Bin(value) => serializer.serialize_bytes(value),
            RawRow::List(items) => {
                let mut seq = serializer.serialize_seq(Some(items.len()))?;
                for item in items {
                    seq.serialize_element(item)?;
                }
                seq.end()
            }
            RawRow::Map(entries) => {
                let mut map = serializer.serialize_map(Some(entries.len()))?;
                for (key, value) in entries {
                    map.serialize_entry(key, value)?;
                }
                map.end()
            }
        }
    }
}
