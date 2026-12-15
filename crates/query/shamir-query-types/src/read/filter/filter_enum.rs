//! Filter enum for WHERE, HAVING, UPDATE, DELETE clauses.

use serde::ser::Serializer;
use serde::{Deserialize, Deserializer, Serialize};

use super::{FilterValue, IdPath};
use crate::read::SelectExpr;
use crate::wire::codec::external_enum::{
    EXTERNAL_ENUM_INVALID_IDENTIFIER, EXTERNAL_ENUM_INVALID_SHAPE, EXTERNAL_ENUM_MULTIPLE_ENTRIES,
};
use crate::wire::codec::strict_ids::StrictIds;
use crate::wire::codec::{is_wire_mode, IndexedKeys};

/// Maximum nesting depth for filter trees. Deeply-nested `$cond`/`not`/`and`/`or`
/// beyond this cap will be rejected to prevent stack overflow post-handshake.
pub const MAX_FILTER_DEPTH: usize = 64;

/// A complete filter expression (WHERE/HAVING)
#[derive(Debug, Clone, PartialEq)]
pub enum Filter {
    // Comparison operators
    Eq {
        field: IdPath,
        value: FilterValue,
    },
    Ne {
        field: IdPath,
        value: FilterValue,
    },
    Gt {
        field: IdPath,
        value: FilterValue,
    },
    Gte {
        field: IdPath,
        value: FilterValue,
    },
    Lt {
        field: IdPath,
        value: FilterValue,
    },
    Lte {
        field: IdPath,
        value: FilterValue,
    },

    // Pattern matching
    Like {
        field: IdPath,
        pattern: String,
    },
    ILike {
        field: IdPath,
        pattern: String,
    },
    Regex {
        field: IdPath,
        pattern: String,
    },

    // Null checks
    IsNull {
        field: IdPath,
    },
    IsNotNull {
        field: IdPath,
    },

    // Array/containment operators
    In {
        field: IdPath,
        values: Vec<FilterValue>,
    },
    NotIn {
        field: IdPath,
        values: Vec<FilterValue>,
    },
    Contains {
        field: IdPath,
        value: FilterValue,
    },
    ContainsAny {
        field: IdPath,
        values: Vec<FilterValue>,
    },
    ContainsAll {
        field: IdPath,
        values: Vec<FilterValue>,
    },

    // Range
    Between {
        field: IdPath,
        from: FilterValue,
        to: FilterValue,
    },

    // Existence
    Exists {
        field: IdPath,
    },
    NotExists {
        field: IdPath,
    },

    // Logical operators
    And {
        filters: Vec<Filter>,
    },
    Or {
        filters: Vec<Filter>,
    },
    Not {
        filter: Box<Filter>,
    },

    // Shortcut: field equals value
    FieldEq {
        field: IdPath,
        value: FilterValue,
    },

    /// Value-vs-value comparison — no record/field involved. Both `left`
    /// and `right` are independently resolved (via `$query`/`$fn`/`$param`/
    /// literal, exactly like `FilterValue::Expr`) at MATCH time, then
    /// compared. This is the ONLY comparison shape meaningful inside a
    /// `when` guard (see `QueryEntry.when`), which has no per-row record
    /// to resolve a `IdPath` against — unlike `Eq`/`Ne`/`Gt`/`Gte`/`Lt`/
    /// `Lte`/`FieldEq` above, which stay strictly record-field-based and
    /// are used for real per-row WHERE-clause filtering.
    ValueCompare {
        left: FilterValue,
        /// Named `cmp` (not `op`) because the enclosing `Filter` enum uses
        /// `#[serde(tag = "op")]` for its own variant discriminant — a
        /// field literally named `op` would collide with that internal tag.
        cmp: ValueCompareOp,
        right: FilterValue,
    },

    // ── Index-accelerated operators (Phase 0 — FTS / Functional / Vector) ──
    /// Full-text search on a text field.
    /// mode: "and" (all tokens must match) or "or" (any token matches).
    Fts {
        field: IdPath,
        query: String,
        mode: String,
        /// Optional ranked-result cap for FTS lookups.
        limit: Option<u32>,
    },

    /// Vector similarity search (top-k nearest neighbors).
    ///
    /// V1.1 additive fields (both optional, omitted on the wire when `None`):
    /// * `ef_search` — per-query HNSW exploration width. `None` = adapter
    ///   build-time default. Clamped server-side to `MAX_EF_SEARCH`.
    /// * `oversample` — P3 / V3.1 (leaf 3.1): candidate-widening multiplier
    ///   for filtered ANN. Consumed at the ENGINE level: the engine requests
    ///   `k′ = k × oversample` candidates, applies the residual predicate,
    ///   and retries with a doubled `k′` (up to `MAX_TOPK`) when fewer than
    ///   `k` survive. Default (when `None`) is 2×. Clamped to ≥1×.
    VectorSimilarity {
        field: IdPath,
        query: Vec<f32>,
        k: u32,
        ef_search: Option<u32>,
        oversample: Option<f32>,
    },

    /// Comparison on a computed expression (for functional indexes).
    /// expr_op: "lower" | "upper" | "trim" | "length" | "substring" | "mod"
    /// cmp: "eq" | "lt" | "gt" | "lte" | "gte"
    Computed {
        expr_op: String,
        field: IdPath,
        expr_args: Option<Vec<FilterValue>>,
        cmp: String,
        value: FilterValue,
    },
}

#[derive(Serialize)]
enum FilterRef<'a> {
    Eq {
        field: &'a IdPath,
        value: &'a FilterValue,
    },
    Ne {
        field: &'a IdPath,
        value: &'a FilterValue,
    },
    Gt {
        field: &'a IdPath,
        value: &'a FilterValue,
    },
    Gte {
        field: &'a IdPath,
        value: &'a FilterValue,
    },
    Lt {
        field: &'a IdPath,
        value: &'a FilterValue,
    },
    Lte {
        field: &'a IdPath,
        value: &'a FilterValue,
    },
    Like {
        field: &'a IdPath,
        pattern: &'a String,
    },
    ILike {
        field: &'a IdPath,
        pattern: &'a String,
    },
    Regex {
        field: &'a IdPath,
        pattern: &'a String,
    },
    IsNull {
        field: &'a IdPath,
    },
    IsNotNull {
        field: &'a IdPath,
    },
    In {
        field: &'a IdPath,
        values: &'a Vec<FilterValue>,
    },
    NotIn {
        field: &'a IdPath,
        values: &'a Vec<FilterValue>,
    },
    Contains {
        field: &'a IdPath,
        value: &'a FilterValue,
    },
    ContainsAny {
        field: &'a IdPath,
        values: &'a Vec<FilterValue>,
    },
    ContainsAll {
        field: &'a IdPath,
        values: &'a Vec<FilterValue>,
    },
    Between {
        field: &'a IdPath,
        from: &'a FilterValue,
        to: &'a FilterValue,
    },
    Exists {
        field: &'a IdPath,
    },
    NotExists {
        field: &'a IdPath,
    },
    And {
        filters: &'a Vec<Filter>,
    },
    Or {
        filters: &'a Vec<Filter>,
    },
    Not {
        filter: &'a Filter,
    },
    FieldEq {
        field: &'a IdPath,
        value: &'a FilterValue,
    },
    ValueCompare {
        left: &'a FilterValue,
        cmp: &'a ValueCompareOp,
        right: &'a FilterValue,
    },
    Fts {
        field: &'a IdPath,
        query: &'a String,
        mode: &'a String,
        #[serde(skip_serializing_if = "Option::is_none")]
        limit: Option<&'a u32>,
    },
    VectorSimilarity {
        field: &'a IdPath,
        query: &'a Vec<f32>,
        k: &'a u32,
        #[serde(skip_serializing_if = "Option::is_none")]
        ef_search: Option<&'a u32>,
        #[serde(skip_serializing_if = "Option::is_none")]
        oversample: Option<&'a f32>,
    },
    Computed {
        expr_op: &'a String,
        field: &'a IdPath,
        #[serde(skip_serializing_if = "Option::is_none")]
        expr_args: Option<&'a Vec<FilterValue>>,
        cmp: &'a String,
        value: &'a FilterValue,
    },
}

impl Serialize for Filter {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if !is_wire_mode() {
            return Err(serde::ser::Error::custom(
                "Filter requires numeric wire encoding",
            ));
        }
        let value = match self {
                Filter::Eq { field, value } => FilterRef::Eq { field, value },
                Filter::Ne { field, value } => FilterRef::Ne { field, value },
                Filter::Gt { field, value } => FilterRef::Gt { field, value },
                Filter::Gte { field, value } => FilterRef::Gte { field, value },
                Filter::Lt { field, value } => FilterRef::Lt { field, value },
                Filter::Lte { field, value } => FilterRef::Lte { field, value },
                Filter::Like { field, pattern } => FilterRef::Like { field, pattern },
                Filter::ILike { field, pattern } => FilterRef::ILike { field, pattern },
                Filter::Regex { field, pattern } => FilterRef::Regex { field, pattern },
                Filter::IsNull { field } => FilterRef::IsNull { field },
                Filter::IsNotNull { field } => FilterRef::IsNotNull { field },
                Filter::In { field, values } => FilterRef::In { field, values },
                Filter::NotIn { field, values } => FilterRef::NotIn { field, values },
                Filter::Contains { field, value } => FilterRef::Contains { field, value },
                Filter::ContainsAny { field, values } => FilterRef::ContainsAny { field, values },
                Filter::ContainsAll { field, values } => FilterRef::ContainsAll { field, values },
                Filter::Between { field, from, to } => FilterRef::Between { field, from, to },
                Filter::Exists { field } => FilterRef::Exists { field },
                Filter::NotExists { field } => FilterRef::NotExists { field },
                Filter::And { filters } => FilterRef::And { filters },
                Filter::Or { filters } => FilterRef::Or { filters },
                Filter::Not { filter } => FilterRef::Not {
                    filter: filter.as_ref(),
                },
                Filter::FieldEq { field, value } => FilterRef::FieldEq { field, value },
                Filter::ValueCompare { left, cmp, right } => {
                    FilterRef::ValueCompare { left, cmp, right }
                }
                Filter::Fts {
                    field,
                    query,
                    mode,
                    limit,
                } => FilterRef::Fts {
                    field,
                    query,
                    mode,
                    limit: limit.as_ref(),
                },
                Filter::VectorSimilarity {
                    field,
                    query,
                    k,
                    ef_search,
                    oversample,
                } => FilterRef::VectorSimilarity {
                    field,
                    query,
                    k,
                    ef_search: ef_search.as_ref(),
                    oversample: oversample.as_ref(),
                },
                Filter::Computed {
                    expr_op,
                    field,
                    expr_args,
                    cmp,
                    value,
                } => FilterRef::Computed {
                    expr_op,
                    field,
                    expr_args: expr_args.as_ref(),
                    cmp,
                    value,
                },
            };
        value.serialize(IndexedKeys(serializer))
    }
}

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

/// Comparison operator for [`Filter::ValueCompare`] — a value-vs-value
/// comparison with no record/field involved. Mirrors the 6 comparison
/// variants of `shamir-engine`'s `CompareOp` (kept as a separate type here
/// since `shamir-query-types` does not depend on `shamir-engine`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ValueCompareOp {
    Eq,
    Ne,
    Gt,
    Gte,
    Lt,
    Lte,
}

/// One entry of the combined `Filter`/`FilterValue`/`SelectExpr` depth walk.
enum DepthNode<'a> {
    Filter(&'a Filter),
    Value(&'a FilterValue),
    SelectExpr(&'a crate::read::SelectExpr),
}

fn check_depth(depth: usize) -> Result<(), String> {
    if depth > MAX_FILTER_DEPTH {
        Err(format!("filter nesting depth exceeds {}", MAX_FILTER_DEPTH))
    } else {
        Ok(())
    }
}

pub fn check_filter_depth(filter: &Filter) -> Result<(), String> {
    check_filter_depth_at(filter, 1)
}

/// Validate nesting in an executable value surface (`FilterValue` or select expression).
pub fn check_filter_value_depth(value: &FilterValue) -> Result<(), String> {
    check_depth_tree(DepthNode::Value(value), 1)
}

pub fn check_select_expr_depth(expr: &crate::read::SelectExpr) -> Result<(), String> {
    check_depth_tree(DepthNode::SelectExpr(expr), 1)
}

fn check_depth_tree<'a>(root: DepthNode<'a>, start_depth: usize) -> Result<(), String> {
    let mut stack: Vec<(DepthNode<'a>, usize)> = vec![(root, start_depth)];
    while let Some((current, depth)) = stack.pop() {
        check_depth(depth)?;
        match current {
            DepthNode::Filter(f) => push_filter_children(f, depth, &mut stack),
            DepthNode::Value(v) => push_value_children(v, depth, &mut stack),
            DepthNode::SelectExpr(e) => push_select_expr_children(e, depth, &mut stack),
        }
    }
    Ok(())
}

/// Validate that a filter tree does not exceed `MAX_FILTER_DEPTH`, with the
/// root considered to already sit at `start_depth` levels of accumulated
/// nesting.
/// Callers checking a subtree in a larger structure should pass its accumulated
/// nesting depth as `start_depth`.
///
/// Walks both filter nesting and embedded FilterValue trees iteratively.
pub fn check_filter_depth_at(filter: &Filter, start_depth: usize) -> Result<(), String> {
    let mut stack: Vec<(DepthNode<'_>, usize)> = vec![(DepthNode::Filter(filter), start_depth)];
    while let Some((current, depth)) = stack.pop() {
        check_depth(depth)?;
        match current {
            DepthNode::Filter(f) => push_filter_children(f, depth, &mut stack),
            DepthNode::Value(v) => push_value_children(v, depth, &mut stack),
            DepthNode::SelectExpr(e) => push_select_expr_children(e, depth, &mut stack),
        }
    }
    Ok(())
}

/// Push `filter`'s immediate `Filter`/`FilterValue` children (at `depth +
/// 1`) onto the depth-walk stack. Mirrors `shamir-engine`'s
/// `compile_filter`/`resolve_filter_query` dispatch shape so every node
/// those functions can recurse into is also visited here.
fn push_filter_children<'a>(
    filter: &'a Filter,
    depth: usize,
    stack: &mut Vec<(DepthNode<'a>, usize)>,
) {
    match filter {
        Filter::And { filters } | Filter::Or { filters } => {
            for f in filters {
                stack.push((DepthNode::Filter(f), depth + 1));
            }
        }
        Filter::Not { filter } => {
            stack.push((DepthNode::Filter(filter), depth + 1));
        }
        Filter::Eq { value, .. }
        | Filter::Ne { value, .. }
        | Filter::Gt { value, .. }
        | Filter::Gte { value, .. }
        | Filter::Lt { value, .. }
        | Filter::Lte { value, .. }
        | Filter::FieldEq { value, .. }
        | Filter::Contains { value, .. } => {
            stack.push((DepthNode::Value(value), depth + 1));
        }
        Filter::In { values, .. }
        | Filter::NotIn { values, .. }
        | Filter::ContainsAny { values, .. }
        | Filter::ContainsAll { values, .. } => {
            for v in values {
                stack.push((DepthNode::Value(v), depth + 1));
            }
        }
        Filter::Between { from, to, .. } => {
            stack.push((DepthNode::Value(from), depth + 1));
            stack.push((DepthNode::Value(to), depth + 1));
        }
        Filter::ValueCompare { left, right, .. } => {
            stack.push((DepthNode::Value(left), depth + 1));
            stack.push((DepthNode::Value(right), depth + 1));
        }
        Filter::Computed {
            expr_args, value, ..
        } => {
            if let Some(args) = expr_args {
                for a in args {
                    stack.push((DepthNode::Value(a), depth + 1));
                }
            }
            stack.push((DepthNode::Value(value), depth + 1));
        }
        Filter::Like { .. }
        | Filter::ILike { .. }
        | Filter::Regex { .. }
        | Filter::IsNull { .. }
        | Filter::IsNotNull { .. }
        | Filter::Exists { .. }
        | Filter::NotExists { .. }
        | Filter::Fts { .. }
        | Filter::VectorSimilarity { .. } => {}
    }
}

/// Push `value`'s immediate `FilterValue`/`Filter` children (at `depth +
/// 1`) onto the depth-walk stack.
fn push_value_children<'a>(
    value: &'a FilterValue,
    depth: usize,
    stack: &mut Vec<(DepthNode<'a>, usize)>,
) {
    match value {
        FilterValue::Array(items) => {
            for item in items {
                stack.push((DepthNode::Value(item), depth + 1));
            }
        }
        FilterValue::FnCall { call } => {
            for arg in call.args() {
                stack.push((DepthNode::Value(arg), depth + 1));
            }
        }
        FilterValue::Expr { expr } => {
            for arg in &expr.args {
                stack.push((DepthNode::Value(arg), depth + 1));
            }
        }
        FilterValue::Cond { cond } => {
            stack.push((DepthNode::Filter(cond.condition.as_ref()), depth + 1));
            stack.push((DepthNode::Value(&cond.then), depth + 1));
            stack.push((DepthNode::Value(&cond.or_else), depth + 1));
        }
        FilterValue::Null
        | FilterValue::Bool(_)
        | FilterValue::Int(_)
        | FilterValue::Float(_)
        | FilterValue::String(_)
        | FilterValue::Binary(_)
        | FilterValue::FieldRef { .. }
        | FilterValue::QueryRef { .. }
        | FilterValue::Param { .. } => {}
    }
}

fn push_select_expr_children<'a>(
    expr: &'a crate::read::SelectExpr,
    depth: usize,
    stack: &mut Vec<(DepthNode<'a>, usize)>,
) {
    match expr {
        SelectExpr::Add { left, right }
        | SelectExpr::Sub { left, right }
        | SelectExpr::Mul { left, right }
        | SelectExpr::Div { left, right } => {
            stack.push((DepthNode::SelectExpr(left), depth + 1));
            stack.push((DepthNode::SelectExpr(right), depth + 1));
        }
        SelectExpr::Field { .. } | SelectExpr::Literal { .. } => {}
    }
}

fn default_fts_mode() -> String {
    "and".to_string()
}
