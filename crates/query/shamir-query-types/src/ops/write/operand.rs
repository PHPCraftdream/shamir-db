use serde::ser::{SerializeMap, SerializeSeq};
use serde::{Deserialize, Serialize};
use serde_bytes::ByteBuf;
use shamir_types::types::common::TMap;
use shamir_types::types::value::{QueryValue, Value};

use crate::filter::FilterValue;
use crate::read::FieldId;
use crate::wire::codec::{is_wire_mode, wire_decode, wire_encode};

const OPERAND_EXTENSION_TAG: i8 = 1;
const REFLECTIVE_KEY_EXTENSION_TAG: i8 = 2;
const REGISTERED_EXTENSION_TAGS: [i8; 2] = [OPERAND_EXTENSION_TAG, REFLECTIVE_KEY_EXTENSION_TAG];
const EXECUTABLE_KEYS: [&str; 5] = ["$fn", "$param", "$query", "$cond", "$expr"];
const RESERVED_KEYS: [&str; 6] = ["$ref", "$fn", "$param", "$query", "$cond", "$expr"];

#[derive(Debug, Clone, PartialEq)]
pub enum DVal {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Binary(Vec<u8>),
    String(String),
    Array(Vec<DVal>),
    Map(TMap<FieldId, DVal>),
    Executable(FilterValue),
    ReflectiveKey { scope: u64, field: FieldId },
}

#[derive(Serialize)]
#[serde(rename = "_ExtStruct")]
struct MessagePackExt((i8, ByteBuf));

struct DValRef<'a>(&'a DVal);

impl Serialize for DValRef<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if !is_wire_mode() {
            return Err(serde::ser::Error::custom(
                "DVal requires numeric wire encoding",
            ));
        }
        match self.0 {
            DVal::Null => serializer.serialize_unit(),
            DVal::Bool(value) => serializer.serialize_bool(*value),
            DVal::Int(value) => serializer.serialize_i64(*value),
            DVal::Float(value) => serializer.serialize_f64(*value),
            DVal::Binary(value) => serializer.serialize_bytes(value),
            DVal::String(value) => serializer.serialize_str(value),
            DVal::Array(values) => {
                let mut output = serializer.serialize_seq(Some(values.len()))?;
                for value in values {
                    output.serialize_element(&DValRef(value))?;
                }
                output.end()
            }
            DVal::Map(values) => {
                let mut output = serializer.serialize_map(Some(values.len()))?;
                for (key, value) in values {
                    let key = field_key(*key);
                    output.serialize_entry(&serde_bytes::Bytes::new(&key), &DValRef(value))?;
                }
                output.end()
            }
            DVal::Executable(value) => {
                if !valid_top_level_operand(value) {
                    return Err(serde::ser::Error::custom(
                        "operand node is not valid in this write-slot context",
                    ));
                }
                if !extension_tag_is_unique() {
                    return Err(serde::ser::Error::custom("operand extension tag collision"));
                }
                let payload = wire_encode(value).map_err(serde::ser::Error::custom)?;
                MessagePackExt((OPERAND_EXTENSION_TAG, ByteBuf::from(payload)))
                    .serialize(serializer)
            }
            DVal::ReflectiveKey { scope, field } => {
                if !extension_tag_is_unique() {
                    return Err(serde::ser::Error::custom("operand extension tag collision"));
                }
                let payload = wire_encode(&(*scope, *field)).map_err(serde::ser::Error::custom)?;
                MessagePackExt((REFLECTIVE_KEY_EXTENSION_TAG, ByteBuf::from(payload)))
                    .serialize(serializer)
            }
        }
    }
}

impl Serialize for DVal {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        DValRef(self).serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for DVal {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        if !is_wire_mode() {
            return Err(serde::de::Error::custom(
                "DVal requires numeric wire encoding",
            ));
        }
        let value = rmpv::Value::deserialize(deserializer)?;
        decode_dval(value).map_err(serde::de::Error::custom)
    }
}

fn field_key(field: FieldId) -> Vec<u8> {
    let value = field.get();
    let width = if value <= u8::MAX as u64 {
        1
    } else if value <= u16::MAX as u64 {
        2
    } else if value <= u32::MAX as u64 {
        4
    } else {
        8
    };
    value.to_le_bytes()[..width].to_vec()
}

fn decode_field_key(key: &[u8]) -> Result<FieldId, String> {
    if !matches!(key.len(), 1 | 2 | 4 | 8) {
        return Err("document field key has invalid width".to_owned());
    }
    let mut bytes = [0; 8];
    bytes[..key.len()].copy_from_slice(key);
    let value = u64::from_le_bytes(bytes);
    let field =
        FieldId::new(value).ok_or_else(|| "document field id must be nonzero".to_owned())?;
    if field_key(field) != key {
        return Err("document field key is not canonically encoded".to_owned());
    }
    Ok(field)
}

fn decode_dval(value: rmpv::Value) -> Result<DVal, String> {
    match value {
        rmpv::Value::Nil => Ok(DVal::Null),
        rmpv::Value::Boolean(value) => Ok(DVal::Bool(value)),
        rmpv::Value::Integer(value) => {
            if let Some(value) = value.as_i64() {
                Ok(DVal::Int(value))
            } else if let Some(value) = value.as_u64().filter(|value| *value <= i64::MAX as u64) {
                Ok(DVal::Int(value as i64))
            } else {
                Err("MessagePack integer is outside the supported range".to_owned())
            }
        }
        rmpv::Value::F32(value) => Ok(DVal::Float(f64::from(value))),
        rmpv::Value::F64(value) => Ok(DVal::Float(value)),
        rmpv::Value::Binary(value) => Ok(DVal::Binary(value)),
        rmpv::Value::String(value) => value
            .as_str()
            .map(|value| DVal::String(value.to_owned()))
            .ok_or_else(|| "MessagePack string is not valid UTF-8".to_owned()),
        rmpv::Value::Array(values) => values
            .into_iter()
            .map(decode_dval)
            .collect::<Result<Vec<_>, _>>()
            .map(DVal::Array),
        rmpv::Value::Map(values) => {
            let mut output = TMap::default();
            for (key, value) in values {
                let key = match key {
                    rmpv::Value::Binary(key) => decode_field_key(&key)?,
                    _ => return Err("document field key is not a BIN value".to_owned()),
                };
                if output.contains_key(&key) {
                    return Err("duplicate document field id".to_owned());
                }
                output.insert(key, decode_dval(value)?);
            }
            Ok(DVal::Map(output))
        }
        rmpv::Value::Ext(tag, payload) => {
            if !extension_tag_is_unique() {
                return Err("operand extension tag collision".to_owned());
            }
            match tag {
                OPERAND_EXTENSION_TAG => {
                    let operand: FilterValue =
                        wire_decode(&payload).map_err(|error| error.to_string())?;
                    if !valid_top_level_operand(&operand) {
                        return Err(
                            "operand node is not valid in this write-slot context".to_owned()
                        );
                    }
                    Ok(DVal::Executable(operand))
                }
                REFLECTIVE_KEY_EXTENSION_TAG => {
                    let (scope, field): (u64, FieldId) =
                        wire_decode(&payload).map_err(|error| error.to_string())?;
                    if wire_encode(&(scope, field)).map_err(|error| error.to_string())? != payload {
                        return Err("reflective key payload is not canonically encoded".to_owned());
                    }
                    Ok(DVal::ReflectiveKey { scope, field })
                }
                _ => Err(format!("unexpected DVal extension tag {tag}")),
            }
        }
    }
}

pub(crate) struct WriteDValRef<'a>(pub &'a DVal);

impl Serialize for WriteDValRef<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if contains_reflective_key(self.0) {
            return Err(serde::ser::Error::custom(
                "reflective keys are not valid in write-value slots",
            ));
        }
        self.0.serialize(serializer)
    }
}

pub(crate) fn serialize_write_dval<S: serde::Serializer>(
    value: &DVal,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    WriteDValRef(value).serialize(serializer)
}

pub(crate) fn deserialize_write_dval<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<DVal, D::Error> {
    let value = DVal::deserialize(deserializer)?;
    if contains_reflective_key(&value) {
        return Err(serde::de::Error::custom(
            "reflective keys are not valid in write-value slots",
        ));
    }
    Ok(value)
}

fn contains_reflective_key(value: &DVal) -> bool {
    match value {
        DVal::ReflectiveKey { .. } => true,
        DVal::Array(values) => values.iter().any(contains_reflective_key),
        DVal::Map(values) => values.values().any(contains_reflective_key),
        _ => false,
    }
}

struct OperandValue<'a>(&'a QueryValue);

impl Serialize for OperandValue<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if !is_wire_mode() {
            return self.0.serialize(serializer);
        }
        match self.0 {
            Value::Map(map) => {
                if let Some(operand) = executable_map(map).map_err(serde::ser::Error::custom)? {
                    if !extension_tag_is_unique() {
                        return Err(serde::ser::Error::custom("operand extension tag collision"));
                    }
                    let payload = wire_encode(&operand).map_err(serde::ser::Error::custom)?;
                    return MessagePackExt((OPERAND_EXTENSION_TAG, ByteBuf::from(payload)))
                        .serialize(serializer);
                }
                let mut output = serializer.serialize_map(Some(map.len()))?;
                for (key, value) in map {
                    output.serialize_entry(key, &OperandValue(value))?;
                }
                output.end()
            }
            Value::List(values) => {
                let mut output = serializer.serialize_seq(Some(values.len()))?;
                for value in values {
                    output.serialize_element(&OperandValue(value))?;
                }
                output.end()
            }
            Value::Set(values) => {
                let mut output = serializer.serialize_seq(Some(values.len()))?;
                for value in values {
                    output.serialize_element(&OperandValue(value))?;
                }
                output.end()
            }
            value => value.serialize(serializer),
        }
    }
}

struct DecodedValue(QueryValue);

impl<'de> Deserialize<'de> for DecodedValue {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = rmpv::Value::deserialize(deserializer)?;
        decode_value(value)
            .map(DecodedValue)
            .map_err(serde::de::Error::custom)
    }
}

fn executable_map(map: &TMap<String, QueryValue>) -> Result<Option<FilterValue>, String> {
    if !map.keys().any(|key| RESERVED_KEYS.contains(&key.as_str())) {
        return Ok(None);
    }
    if map.contains_key("$ref")
        && !map
            .keys()
            .any(|key| EXECUTABLE_KEYS.contains(&key.as_str()))
    {
        return Ok(None);
    }
    if map
        .keys()
        .filter(|key| EXECUTABLE_KEYS.contains(&key.as_str()))
        .count()
        != 1
    {
        return Err("reserved operand map has conflicting marker keys".to_owned());
    }
    let operand = FilterValue::try_from_query_value_ref(&Value::Map(map.clone()))
        .map_err(|error| error.to_string())?;
    if !valid_write_operand(&operand, false) {
        return Err("operand node is not valid in this write-slot context".to_owned());
    }
    Ok(Some(operand))
}

fn valid_top_level_operand(value: &FilterValue) -> bool {
    matches!(
        value,
        FilterValue::QueryRef { .. }
            | FilterValue::FnCall { .. }
            | FilterValue::Expr { .. }
            | FilterValue::Cond { .. }
            | FilterValue::Param { .. }
    ) && valid_write_operand(value, false)
}

fn valid_write_operand(value: &FilterValue, allow_ref: bool) -> bool {
    match value {
        FilterValue::FieldRef { .. } => allow_ref,
        FilterValue::FnCall { call } => {
            call.args().iter().all(|arg| valid_write_operand(arg, true))
        }
        FilterValue::Array(values) => values.iter().all(|value| valid_write_operand(value, false)),
        FilterValue::Expr { expr } => expr
            .args
            .iter()
            .all(|value| valid_write_operand(value, false)),
        FilterValue::Cond { cond } => {
            valid_write_operand(&cond.then, false) && valid_write_operand(&cond.or_else, false)
        }
        _ => true,
    }
}

fn decode_value(value: rmpv::Value) -> Result<QueryValue, String> {
    match value {
        rmpv::Value::Nil => Ok(Value::Null),
        rmpv::Value::Boolean(value) => Ok(Value::Bool(value)),
        rmpv::Value::Integer(value) => {
            if let Some(value) = value.as_i64() {
                Ok(Value::Int(value))
            } else if let Some(value) = value.as_u64() {
                if value <= i64::MAX as u64 {
                    Ok(Value::Int(value as i64))
                } else {
                    Ok(Value::Big(num_bigint::BigInt::from(value)))
                }
            } else {
                Err("MessagePack integer is outside the supported range".to_owned())
            }
        }
        rmpv::Value::F32(value) => Ok(Value::F64(f64::from(value))),
        rmpv::Value::F64(value) => Ok(Value::F64(value)),
        rmpv::Value::String(value) => value
            .as_str()
            .map(|value| Value::Str(value.to_owned()))
            .ok_or_else(|| "MessagePack string is not valid UTF-8".to_owned()),
        rmpv::Value::Binary(value) => Ok(Value::Bin(value)),
        rmpv::Value::Array(values) => values
            .into_iter()
            .map(decode_value)
            .collect::<Result<Vec<_>, _>>()
            .map(Value::List),
        rmpv::Value::Map(values) => {
            let mut output = TMap::default();
            for (key, value) in values {
                let key = key
                    .as_str()
                    .ok_or_else(|| "write-slot map key is not a string".to_owned())?
                    .to_owned();
                if output.contains_key(&key) {
                    return Err(format!("duplicate write-slot map key: {key}"));
                }
                if EXECUTABLE_KEYS.contains(&key.as_str()) {
                    return Err(
                        "numeric executable slot contains an unencoded operand map".to_owned()
                    );
                }
                output.insert(key, decode_value(value)?);
            }
            Ok(Value::Map(output))
        }
        rmpv::Value::Ext(tag, payload) => {
            if !extension_tag_is_unique() {
                return Err("operand extension tag collision".to_owned());
            }
            if tag != OPERAND_EXTENSION_TAG {
                return Err(format!("unexpected operand extension tag {tag}"));
            }
            let operand: FilterValue = wire_decode(&payload).map_err(|error| error.to_string())?;
            if !valid_write_operand(&operand, false) {
                return Err("operand node is not valid in this write-slot context".to_owned());
            }
            // The FilterValue → QueryValue conversion must use the NAMED
            // serde form: this runs inside the outer wire-mode decode, so an
            // unguarded `to_vec_named` would emit FilterValue's numeric
            // (integer-keyed) form and the QueryValue reader would reject
            // the numeric variant id as a map key.
            let named = crate::wire::codec::with_named_mode(|| rmp_serde::to_vec_named(&operand))
                .map_err(|error| error.to_string())?;
            rmp_serde::from_slice(&named).map_err(|error| error.to_string())
        }
    }
}

pub(super) fn serialize_value<S: serde::Serializer>(
    value: &QueryValue,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    OperandValue(value).serialize(serializer)
}

pub(super) fn deserialize_value<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<QueryValue, D::Error> {
    if !is_wire_mode() {
        return QueryValue::deserialize(deserializer);
    }
    DecodedValue::deserialize(deserializer).map(|value| value.0)
}

pub(super) fn serialize_values<S: serde::Serializer>(
    values: &[QueryValue],
    serializer: S,
) -> Result<S::Ok, S::Error> {
    let mut output = serializer.serialize_seq(Some(values.len()))?;
    for value in values {
        output.serialize_element(&OperandValue(value))?;
    }
    output.end()
}

pub(super) fn deserialize_values<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<QueryValue>, D::Error> {
    if !is_wire_mode() {
        return Vec::<QueryValue>::deserialize(deserializer);
    }
    Vec::<DecodedValue>::deserialize(deserializer)
        .map(|values| values.into_iter().map(|value| value.0).collect())
}

fn extension_tag_is_unique() -> bool {
    !REGISTERED_EXTENSION_TAGS
        .iter()
        .enumerate()
        .any(|(index, tag)| REGISTERED_EXTENSION_TAGS[..index].contains(tag))
}
