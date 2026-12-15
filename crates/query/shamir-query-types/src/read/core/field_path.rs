use std::fmt;

use serde::de::{Error, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// A nonzero field identifier published by the owning repository.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FieldId(u64);

impl FieldId {
    pub fn new(value: u64) -> Option<Self> {
        (value != 0).then_some(Self(value))
    }

    pub const fn get(self) -> u64 {
        self.0
    }
}

impl Serialize for FieldId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if !crate::wire::codec::is_wire_mode() {
            return Err(serde::ser::Error::custom(
                "FieldId requires numeric wire encoding",
            ));
        }
        serializer.serialize_u64(self.0)
    }
}

impl<'de> Deserialize<'de> for FieldId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        if !crate::wire::codec::is_wire_mode() {
            return Err(serde::de::Error::custom(
                "FieldId requires numeric wire decoding",
            ));
        }
        deserializer.deserialize_any(FieldIdVisitor)
    }
}

struct FieldIdVisitor;

impl<'de> Visitor<'de> for FieldIdVisitor {
    type Value = FieldId;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a nonzero unsigned field identifier")
    }

    fn visit_u8<E: Error>(self, value: u8) -> Result<Self::Value, E> {
        self.visit_u64(u64::from(value))
    }

    fn visit_u16<E: Error>(self, value: u16) -> Result<Self::Value, E> {
        self.visit_u64(u64::from(value))
    }

    fn visit_u32<E: Error>(self, value: u32) -> Result<Self::Value, E> {
        self.visit_u64(u64::from(value))
    }

    fn visit_u64<E: Error>(self, value: u64) -> Result<Self::Value, E> {
        FieldId::new(value).ok_or_else(|| E::custom("field id must be nonzero"))
    }
}

/// An ordered, nonempty path of repository-published field identifiers.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
pub struct IdPath(Vec<FieldId>);

impl IdPath {
    pub fn new(segments: Vec<FieldId>) -> Option<Self> {
        (!segments.is_empty()).then_some(Self(segments))
    }

    pub fn segments(&self) -> &[FieldId] {
        &self.0
    }
}

impl<'de> Deserialize<'de> for IdPath {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct PathVisitor;
        impl<'de> Visitor<'de> for PathVisitor {
            type Value = IdPath;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a nonempty array of field identifiers")
            }

            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<Self::Value, A::Error> {
                let mut segments = Vec::new();
                while let Some(segment) = seq.next_element::<FieldId>()? {
                    segments.push(segment);
                }
                IdPath::new(segments)
                    .ok_or_else(|| serde::de::Error::custom("field path must not be empty"))
            }
        }
        deserializer.deserialize_seq(PathVisitor)
    }
}

/// Request-local operation slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct OpSlot(pub u64);

/// Request-local binding slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct BindingSlot(pub u64);

/// Request-local output-column slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct OutputSlot(pub u64);

/// Request-local presentation label associated with an output slot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LabelSlot(pub String);

/// A field source or a request-local projected column.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum FieldTarget {
    Source(IdPath),
    Output(OutputSlot),
    RecordIdentity,
}

/// A request-local repository scope entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScopeTable {
    pub repo: String,
    pub incarnation: Vec<u8>,
}

/// Compatibility alias for builder-facing named paths, not a wire key.
pub type FieldPath = Vec<String>;
