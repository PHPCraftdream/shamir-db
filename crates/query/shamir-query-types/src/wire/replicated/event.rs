use serde::{Deserialize, Serialize};
use shamir_types::access::Actor;

/// Numeric Pull DTO. Engine `RecordChange.value` uses an array-of-byte-integers adapter; this new wire DTO uses bin for both byte fields, without changing engine/storage serde. Interner names occur only in `field_bindings`, the sanctioned id-to-name rule download.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplicatedEvent {
    pub repo: String,
    pub commit_version: u64,
    pub tx_id: u64,
    pub actor: Actor,
    pub timestamp_ns: u64,
    pub changes: Vec<ReplicatedRecordChange>,
    pub field_bindings: Vec<(u64, String)>,
}

/// Record-level operation carried by a replication Pull event.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplicatedRecordChange {
    pub table: String,
    #[serde(with = "serde_bytes")]
    pub key: Vec<u8>,
    pub op: ReplicatedChangeOp,
    #[serde(with = "optional_bin")]
    pub value: Option<Vec<u8>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReplicatedChangeOp {
    Put,
    Delete,
}

mod optional_bin {
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(
        value: &Option<Vec<u8>>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        match value {
            Some(bytes) => serializer.serialize_some(serde_bytes::Bytes::new(bytes)),
            None => serializer.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<Vec<u8>>, D::Error> {
        Option::<serde_bytes::ByteBuf>::deserialize(deserializer)
            .map(|value| value.map(serde_bytes::ByteBuf::into_vec))
    }
}
