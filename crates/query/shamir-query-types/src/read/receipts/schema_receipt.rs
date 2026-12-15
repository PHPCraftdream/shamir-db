use serde::ser::SerializeMap;
use serde::{Deserialize, Serialize, Serializer};

use crate::admin::{BufferConfigDto, FieldRuleDto, Retention};
use crate::wire::codec::{is_wire_mode, WireCodec};

fn deserialize_double_option<'de, T, D>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: serde::Deserializer<'de>,
{
    Deserialize::deserialize(deserializer).map(Some)
}

mod numeric_only {
    use super::*;
    pub fn serialize<T: Serialize, S: Serializer>(_: &T, _: S) -> Result<S::Ok, S::Error> {
        Err(serde::ser::Error::custom(
            "schema receipt requires numeric wire encoding",
        ))
    }
    pub fn deserialize<'de, T, D>(_: D) -> Result<T, D::Error>
    where
        T: Deserialize<'de>,
        D: serde::Deserializer<'de>,
    {
        Err(serde::de::Error::custom(
            "schema receipt requires numeric wire decoding",
        ))
    }
}

#[derive(Debug, Clone, PartialEq, WireCodec)]
#[serde(remote = "Self", deny_unknown_fields)]
#[wire_codec(crate = "crate")]
pub struct SchemaGetReceipt {
    pub table: String,
    pub repo: String,
    pub schema: Vec<FieldRuleDto>,
    pub schema_version: u64,
}

/// Schema mutation payload. Double options preserve omitted versus explicit nil.
#[derive(Debug, Clone, PartialEq, WireCodec)]
#[serde(remote = "Self", deny_unknown_fields)]
#[wire_codec(crate = "crate")]
pub struct SchemaMutationReceipt {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub table: Option<Option<String>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub repo: Option<Option<String>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub ok: Option<Option<bool>>,
    pub schema_version: u64,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub removed: Option<Option<bool>>,
}

/// Catalogue index entry; index names are strings, never field paths.
#[derive(Debug, Clone, PartialEq, WireCodec)]
#[serde(remote = "Self", deny_unknown_fields)]
#[wire_codec(crate = "crate")]
pub struct SchemaIndexEntry {
    pub name: String,
    pub unique: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
}

/// Validator catalogue binding.
#[derive(Debug, Clone, PartialEq, WireCodec)]
#[serde(remote = "Self", deny_unknown_fields)]
#[wire_codec(crate = "crate")]
pub struct ValidatorBindingDto {
    pub validator_id: String,
    pub priority: u16,
}

/// Numeric record-25 DESCRIBE TABLE body, members 0 through 10.
#[derive(Debug, Clone, PartialEq, WireCodec)]
#[serde(remote = "Self", deny_unknown_fields)]
#[wire_codec(crate = "crate")]
pub struct DescribeTableReceipt {
    pub table: String,
    pub repo: String,
    pub schema: Vec<FieldRuleDto>,
    pub schema_version: u64,
    pub indexes: Vec<SchemaIndexEntry>,
    pub validators: Vec<ValidatorBindingDto>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub retention: Option<Option<Retention>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub buffer: Option<Option<BufferConfigDto>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub owner: Option<Option<String>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub group: Option<Option<String>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub mode: Option<Option<u32>>,
}

fn serialize_list_indexes_target<S: Serializer>(
    target: &u8,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    if *target != 3 {
        return Err(serde::ser::Error::custom("LIST INDEXES target must be 3"));
    }
    serializer.serialize_u8(*target)
}

fn deserialize_list_indexes_target<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<u8, D::Error> {
    let target = u8::deserialize(deserializer)?;
    if target != 3 {
        return Err(serde::de::Error::custom("LIST INDEXES target must be 3"));
    }
    Ok(target)
}

/// LIST INDEXES target 3; table/repo are recovered from the request.
#[derive(Debug, Clone, PartialEq, WireCodec)]
#[serde(remote = "Self", deny_unknown_fields)]
#[wire_codec(crate = "crate")]
pub struct ListIndexesReceipt {
    #[serde(
        serialize_with = "serialize_list_indexes_target",
        deserialize_with = "deserialize_list_indexes_target"
    )]
    pub target: u8,
    pub indexes: Vec<SchemaIndexEntry>,
}

/// Tag-18 payload with the existing BatchOp tag and operation-specific payload.
#[derive(Debug, Clone, PartialEq)]
pub enum SchemaReceiptDto {
    Get(SchemaGetReceipt),
    Mutation {
        operation_tag: u8,
        receipt: SchemaMutationReceipt,
    },
}

impl Serialize for SchemaReceiptDto {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if !is_wire_mode() {
            return Err(serde::ser::Error::custom(
                "schema receipt requires numeric wire encoding",
            ));
        }
        let mut map = serializer.serialize_map(Some(2))?;
        match self {
            Self::Get(value) => {
                map.serialize_entry(&0u8, &55u8)?;
                map.serialize_entry(&1u8, value)?;
            }
            Self::Mutation {
                operation_tag,
                receipt,
            } => {
                if !matches!(*operation_tag, 52..=54) {
                    return Err(serde::ser::Error::custom(
                        "invalid schema mutation operation tag",
                    ));
                }
                map.serialize_entry(&0u8, operation_tag)?;
                map.serialize_entry(&1u8, receipt)?;
            }
        }
        map.end()
    }
}

impl<'de> Deserialize<'de> for SchemaReceiptDto {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        if !is_wire_mode() {
            return Err(serde::de::Error::custom(
                "schema receipt requires numeric wire decoding",
            ));
        }
        deserializer.deserialize_map(SchemaReceiptVisitor)
    }
}

struct SchemaReceiptVisitor;
impl<'de> serde::de::Visitor<'de> for SchemaReceiptVisitor {
    type Value = SchemaReceiptDto;
    fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("schema receipt with numeric members 0 and 1")
    }
    fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut tag = None;
        let mut payload: Option<SchemaReceiptPayloadOwned> = None;
        while let Some(key) = map.next_key::<u8>()? {
            match key {
                0 if tag.is_none() => tag = Some(map.next_value::<u8>()?),
                1 if payload.is_none() => {
                    let op = tag.ok_or_else(|| {
                        serde::de::Error::custom("schema op tag must precede payload")
                    })?;
                    payload = Some(match op {
                        55 => SchemaReceiptPayloadOwned::Get(map.next_value()?),
                        52..=54 => SchemaReceiptPayloadOwned::Mutation(map.next_value()?),
                        _ => return Err(serde::de::Error::custom("unknown schema operation tag")),
                    });
                }
                _ => {
                    return Err(serde::de::Error::custom(
                        "invalid or duplicate schema receipt member",
                    ))
                }
            }
        }
        match (tag, payload) {
            (Some(55), Some(SchemaReceiptPayloadOwned::Get(value))) => {
                Ok(SchemaReceiptDto::Get(value))
            }
            (Some(op @ 52..=54), Some(SchemaReceiptPayloadOwned::Mutation(receipt))) => {
                Ok(SchemaReceiptDto::Mutation {
                    operation_tag: op,
                    receipt,
                })
            }
            _ => Err(serde::de::Error::custom("incomplete schema receipt")),
        }
    }
}

enum SchemaReceiptPayloadOwned {
    Get(SchemaGetReceipt),
    Mutation(SchemaMutationReceipt),
}
