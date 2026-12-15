use crate::access::Actor;
use crate::wire::codec::WireCodec;
use serde::{Deserialize, Serialize};

/// Numeric Pull DTO. Engine `RecordChange.value` uses an array-of-byte-integers adapter; this new wire DTO uses bin for both byte fields, without changing engine/storage serde. Interner names occur only in `field_bindings`, the sanctioned id-to-name rule download.
#[derive(Clone, Debug, PartialEq, Eq, WireCodec)]
#[serde(remote = "Self")]
#[wire_codec(crate = "crate")]
pub struct ReplicatedEvent {
    pub repo: String,
    pub commit_version: u64,
    pub tx_id: u64,
    #[serde(with = "actor_numeric")]
    pub actor: Actor,
    pub timestamp_ns: u64,
    pub changes: Vec<ReplicatedRecordChange>,
    pub field_bindings: Vec<(u64, String)>,
}

/// Record-level operation carried by a replication Pull event.
#[derive(Clone, Debug, PartialEq, Eq, WireCodec)]
#[serde(remote = "Self")]
#[wire_codec(crate = "crate")]
pub struct ReplicatedRecordChange {
    pub table: String,
    #[serde(with = "serde_bytes")]
    pub key: Vec<u8>,
    pub op: ReplicatedChangeOp,
    #[serde(with = "optional_bin")]
    pub value: Option<Vec<u8>>,
}

/// Mutation kind for one replicated record.
#[derive(Clone, Copy, Debug, PartialEq, Eq, WireCodec)]
#[serde(remote = "Self")]
#[wire_codec(crate = "crate")]
pub enum ReplicatedChangeOp {
    Put,
    Delete,
}

#[derive(Clone, Debug, PartialEq, Eq, WireCodec)]
#[serde(remote = "Self")]
#[wire_codec(crate = "crate")]
enum NumericActor {
    System,
    Admin(u64),
    User(u64),
}

mod actor_numeric {
    use super::{Actor, NumericActor};
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<S: Serializer>(actor: &Actor, serializer: S) -> Result<S::Ok, S::Error> {
        let numeric = match actor {
            Actor::System => NumericActor::System,
            Actor::Admin(id) => NumericActor::Admin(*id),
            Actor::User(id) => NumericActor::User(*id),
        };
        numeric.serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Actor, D::Error> {
        match NumericActor::deserialize(deserializer)? {
            NumericActor::System => Ok(Actor::System),
            NumericActor::Admin(id) => Ok(Actor::Admin(id)),
            NumericActor::User(id) => Ok(Actor::User(id)),
        }
    }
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
