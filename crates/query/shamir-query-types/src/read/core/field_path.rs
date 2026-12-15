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
        serializer.serialize_u64(self.0)
    }
}

impl<'de> Deserialize<'de> for FieldId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = u64::deserialize(deserializer)?;
        Self::new(value).ok_or_else(|| serde::de::Error::custom("field id must be nonzero"))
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
        let segments = Vec::<FieldId>::deserialize(deserializer)?;
        Self::new(segments).ok_or_else(|| serde::de::Error::custom("field path must not be empty"))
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
