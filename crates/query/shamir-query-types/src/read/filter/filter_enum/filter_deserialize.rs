//! Strict wire deserialization of `Filter`.

use super::filter_type::Filter;
use super::value_compare_op::ValueCompareOp;
use crate::read::filter::{FilterValue, IdPath};
use crate::wire::codec::external_enum::{
    EXTERNAL_ENUM_INVALID_IDENTIFIER, EXTERNAL_ENUM_INVALID_SHAPE, EXTERNAL_ENUM_MULTIPLE_ENTRIES,
};
use crate::wire::codec::strict_ids::StrictIds;
use serde::de::{Error as _, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};
use std::fmt;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FilterFieldValue {
    field: IdPath,
    value: FilterValue,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FilterFieldPattern {
    field: IdPath,
    pattern: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FilterFieldOnly {
    field: IdPath,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FilterFieldValues {
    field: IdPath,
    values: Vec<FilterValue>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FilterBetween {
    field: IdPath,
    from: FilterValue,
    to: FilterValue,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FilterFilters {
    filters: Vec<Filter>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FilterNot {
    filter: Box<Filter>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FilterValueCompare {
    left: FilterValue,
    cmp: ValueCompareOp,
    right: FilterValue,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FilterFts {
    field: IdPath,
    query: String,
    #[serde(default = "default_fts_mode")]
    mode: String,
    #[serde(default)]
    limit: Option<u32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FilterVectorSimilarity {
    field: IdPath,
    query: Vec<f32>,
    k: u32,
    #[serde(default)]
    ef_search: Option<u32>,
    #[serde(default)]
    oversample: Option<f32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FilterComputed {
    expr_op: String,
    field: IdPath,
    #[serde(default)]
    expr_args: Option<Vec<FilterValue>>,
    cmp: String,
    value: FilterValue,
}

struct FilterVariantId(u64);

impl<'de> Deserialize<'de> for FilterVariantId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct IdVisitor;

        impl<'de> Visitor<'de> for IdVisitor {
            type Value = FilterVariantId;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("an unsigned filter variant identifier")
            }

            fn visit_u8<E: serde::de::Error>(self, value: u8) -> Result<Self::Value, E> {
                Ok(FilterVariantId(u64::from(value)))
            }

            fn visit_u16<E: serde::de::Error>(self, value: u16) -> Result<Self::Value, E> {
                Ok(FilterVariantId(u64::from(value)))
            }

            fn visit_u32<E: serde::de::Error>(self, value: u32) -> Result<Self::Value, E> {
                Ok(FilterVariantId(u64::from(value)))
            }

            fn visit_u64<E: serde::de::Error>(self, value: u64) -> Result<Self::Value, E> {
                Ok(FilterVariantId(value))
            }

            fn visit_u128<E: serde::de::Error>(self, value: u128) -> Result<Self::Value, E> {
                u64::try_from(value)
                    .map(FilterVariantId)
                    .map_err(|_| E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
        }

        deserializer.deserialize_identifier(IdVisitor)
    }
}

struct FilterVisitor;

impl FilterVisitor {
    fn unit<E: serde::de::Error>(id: u64) -> Result<Filter, E> {
        if id < 27 {
            Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
        } else {
            Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
        }
    }
}

impl<'de> Visitor<'de> for FilterVisitor {
    type Value = Filter;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("an unsigned filter variant id or one-entry map")
    }

    fn visit_u8<E: serde::de::Error>(self, id: u8) -> Result<Self::Value, E> {
        Self::unit(u64::from(id))
    }

    fn visit_u16<E: serde::de::Error>(self, id: u16) -> Result<Self::Value, E> {
        Self::unit(u64::from(id))
    }

    fn visit_u32<E: serde::de::Error>(self, id: u32) -> Result<Self::Value, E> {
        Self::unit(u64::from(id))
    }

    fn visit_u64<E: serde::de::Error>(self, id: u64) -> Result<Self::Value, E> {
        Self::unit(id)
    }

    fn visit_u128<E: serde::de::Error>(self, id: u128) -> Result<Self::Value, E> {
        if id < 27 {
            Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
        } else {
            Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
        }
    }

    fn visit_i8<E: serde::de::Error>(self, _: i8) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
    }

    fn visit_i16<E: serde::de::Error>(self, _: i16) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
    }

    fn visit_i32<E: serde::de::Error>(self, _: i32) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
    }

    fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
    }

    fn visit_i128<E: serde::de::Error>(self, _: i128) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let id = map
            .next_key::<FilterVariantId>()?
            .ok_or_else(|| A::Error::custom(EXTERNAL_ENUM_INVALID_SHAPE))?
            .0;
        let filter = match id {
            0 => {
                let p = map.next_value::<FilterFieldValue>()?;
                Filter::Eq {
                    field: p.field,
                    value: p.value,
                }
            }
            1 => {
                let p = map.next_value::<FilterFieldValue>()?;
                Filter::Ne {
                    field: p.field,
                    value: p.value,
                }
            }
            2 => {
                let p = map.next_value::<FilterFieldValue>()?;
                Filter::Gt {
                    field: p.field,
                    value: p.value,
                }
            }
            3 => {
                let p = map.next_value::<FilterFieldValue>()?;
                Filter::Gte {
                    field: p.field,
                    value: p.value,
                }
            }
            4 => {
                let p = map.next_value::<FilterFieldValue>()?;
                Filter::Lt {
                    field: p.field,
                    value: p.value,
                }
            }
            5 => {
                let p = map.next_value::<FilterFieldValue>()?;
                Filter::Lte {
                    field: p.field,
                    value: p.value,
                }
            }
            6 => {
                let p = map.next_value::<FilterFieldPattern>()?;
                Filter::Like {
                    field: p.field,
                    pattern: p.pattern,
                }
            }
            7 => {
                let p = map.next_value::<FilterFieldPattern>()?;
                Filter::ILike {
                    field: p.field,
                    pattern: p.pattern,
                }
            }
            8 => {
                let p = map.next_value::<FilterFieldPattern>()?;
                Filter::Regex {
                    field: p.field,
                    pattern: p.pattern,
                }
            }
            9 => {
                let p = map.next_value::<FilterFieldOnly>()?;
                Filter::IsNull { field: p.field }
            }
            10 => {
                let p = map.next_value::<FilterFieldOnly>()?;
                Filter::IsNotNull { field: p.field }
            }
            11 => {
                let p = map.next_value::<FilterFieldValues>()?;
                Filter::In {
                    field: p.field,
                    values: p.values,
                }
            }
            12 => {
                let p = map.next_value::<FilterFieldValues>()?;
                Filter::NotIn {
                    field: p.field,
                    values: p.values,
                }
            }
            13 => {
                let p = map.next_value::<FilterFieldValue>()?;
                Filter::Contains {
                    field: p.field,
                    value: p.value,
                }
            }
            14 => {
                let p = map.next_value::<FilterFieldValues>()?;
                Filter::ContainsAny {
                    field: p.field,
                    values: p.values,
                }
            }
            15 => {
                let p = map.next_value::<FilterFieldValues>()?;
                Filter::ContainsAll {
                    field: p.field,
                    values: p.values,
                }
            }
            16 => {
                let p = map.next_value::<FilterBetween>()?;
                Filter::Between {
                    field: p.field,
                    from: p.from,
                    to: p.to,
                }
            }
            17 => {
                let p = map.next_value::<FilterFieldOnly>()?;
                Filter::Exists { field: p.field }
            }
            18 => {
                let p = map.next_value::<FilterFieldOnly>()?;
                Filter::NotExists { field: p.field }
            }
            19 => {
                let p = map.next_value::<FilterFilters>()?;
                Filter::And { filters: p.filters }
            }
            20 => {
                let p = map.next_value::<FilterFilters>()?;
                Filter::Or { filters: p.filters }
            }
            21 => {
                let p = map.next_value::<FilterNot>()?;
                Filter::Not { filter: p.filter }
            }
            22 => {
                let p = map.next_value::<FilterFieldValue>()?;
                Filter::FieldEq {
                    field: p.field,
                    value: p.value,
                }
            }
            23 => {
                let p = map.next_value::<FilterValueCompare>()?;
                Filter::ValueCompare {
                    left: p.left,
                    cmp: p.cmp,
                    right: p.right,
                }
            }
            24 => {
                let p = map.next_value::<FilterFts>()?;
                Filter::Fts {
                    field: p.field,
                    query: p.query,
                    mode: p.mode,
                    limit: p.limit,
                }
            }
            25 => {
                let p = map.next_value::<FilterVectorSimilarity>()?;
                Filter::VectorSimilarity {
                    field: p.field,
                    query: p.query,
                    k: p.k,
                    ef_search: p.ef_search,
                    oversample: p.oversample,
                }
            }
            26 => {
                let p = map.next_value::<FilterComputed>()?;
                Filter::Computed {
                    expr_op: p.expr_op,
                    field: p.field,
                    expr_args: p.expr_args,
                    cmp: p.cmp,
                    value: p.value,
                }
            }
            _ => return Err(A::Error::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER)),
        };
        if map.next_key::<IgnoredAny>()?.is_some() {
            return Err(A::Error::custom(EXTERNAL_ENUM_MULTIPLE_ENTRIES));
        }
        Ok(filter)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, _: A) -> Result<Self::Value, A::Error> {
        Err(A::Error::custom(EXTERNAL_ENUM_INVALID_SHAPE))
    }

    fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
    }

    fn visit_f32<E: serde::de::Error>(self, _: f32) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
    }

    fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
    }

    fn visit_char<E: serde::de::Error>(self, _: char) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
    }

    fn visit_str<E: serde::de::Error>(self, _: &str) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
    }

    fn visit_borrowed_str<E: serde::de::Error>(self, _: &'de str) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
    }

    fn visit_string<E: serde::de::Error>(self, _: String) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
    }

    fn visit_bytes<E: serde::de::Error>(self, _: &[u8]) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
    }

    fn visit_borrowed_bytes<E: serde::de::Error>(self, _: &'de [u8]) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
    }

    fn visit_byte_buf<E: serde::de::Error>(self, _: Vec<u8>) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
    }

    fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
    }

    fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
    }
}

impl<'de> Deserialize<'de> for Filter {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        StrictIds::new(deserializer).deserialize_any(FilterVisitor)
    }
}

fn default_fts_mode() -> String {
    "and".to_string()
}
