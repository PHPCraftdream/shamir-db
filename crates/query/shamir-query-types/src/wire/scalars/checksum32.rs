//! Mode-aware `[u8; 32]` checksum codec for reply DTOs.
//!
//! Named mode keeps the historical byte form of the schema-migration reply
//! projections: msgpack BIN (`serialize_bytes`), exactly what the
//! hand-built QueryValue maps carried. Wire mode keeps the derived array
//! form: an array of 32 byte integers, the ordinary `[u8; 32]` shape the
//! pinned numeric request goldens use. Deserialization accepts both shapes
//! in both modes (rmp-serde forwards bin to the sequence visitor, and old
//! named replies carry bin while numeric replies carry the array).

use serde::de::{Deserializer, Error, SeqAccess, Visitor};
use serde::ser::Serializer;
use serde::Serialize;

use crate::wire::codec::is_wire_mode;

pub fn serialize<S: Serializer>(checksum: &[u8; 32], serializer: S) -> Result<S::Ok, S::Error> {
    if is_wire_mode() {
        checksum.serialize(serializer)
    } else {
        serializer.serialize_bytes(checksum)
    }
}

pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<[u8; 32], D::Error> {
    deserializer.deserialize_any(Checksum32Visitor)
}

struct Checksum32Visitor;

impl<'de> Visitor<'de> for Checksum32Visitor {
    type Value = [u8; 32];

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a 32-byte migration checksum (bin or array of 32 bytes)")
    }

    fn visit_bytes<E: Error>(self, bytes: &[u8]) -> Result<[u8; 32], E> {
        bytes
            .try_into()
            .map_err(|_| E::invalid_length(bytes.len(), &self))
    }

    fn visit_byte_buf<E: Error>(self, bytes: Vec<u8>) -> Result<[u8; 32], E> {
        self.visit_bytes(&bytes)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<[u8; 32], A::Error> {
        let mut checksum = [0u8; 32];
        for (index, byte) in checksum.iter_mut().enumerate() {
            *byte = seq
                .next_element::<u8>()?
                .ok_or_else(|| Error::invalid_length(index, &self))?;
        }
        Ok(checksum)
    }
}

/// `Option<[u8; 32]>` variant of [`serialize`]/[`deserialize`]: named mode
/// keeps the historical bin-or-absent form of the status reply projection,
/// wire mode keeps the array-or-absent derived form.
pub mod option {
    use serde::de::{Deserializer, Error, Visitor};
    use serde::ser::Serializer;
    use serde::Serialize;

    use super::is_wire_mode;

    pub fn serialize<S: Serializer>(
        checksum: &Option<[u8; 32]>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        match checksum {
            Some(checksum) => {
                if is_wire_mode() {
                    checksum.serialize(serializer)
                } else {
                    serializer.serialize_bytes(checksum)
                }
            }
            None => serializer.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<[u8; 32]>, D::Error> {
        deserializer.deserialize_option(OptionChecksumVisitor)
    }

    struct OptionChecksumVisitor;

    impl<'de> Visitor<'de> for OptionChecksumVisitor {
        type Value = Option<[u8; 32]>;

        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("an optional 32-byte migration checksum")
        }

        fn visit_some<D: Deserializer<'de>>(self, d: D) -> Result<Option<[u8; 32]>, D::Error> {
            super::deserialize(d).map(Some)
        }

        fn visit_none<E: Error>(self) -> Result<Option<[u8; 32]>, E> {
            Ok(None)
        }

        fn visit_unit<E: Error>(self) -> Result<Option<[u8; 32]>, E> {
            Ok(None)
        }
    }
}
