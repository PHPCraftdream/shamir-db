//! Wire serialization of `Filter`.

use super::filter_type::Filter;
use super::value_compare_op::ValueCompareOp;
use crate::read::filter::{FilterValue, IdPath};
use crate::wire::codec::{is_wire_mode, IndexedKeys};
use serde::ser::Serializer;
use serde::Serialize;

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
