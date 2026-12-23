//! Filters no row can answer. The compiler has no node for them, so a caller
//! names the reason here and refuses, before a row is read.

use crate::query::filter::{Filter, FilterValue};
use shamir_query_types::read::FieldTarget;

const VECTOR: &str = "vector similarity has no per-row form: it answers only a read through a \
                      vector index, as the whole WHERE or one conjunct of its top-level AND";
const IDENTITY: &str = "a filter cannot address the record id";
const OUTPUT: &str = "a filter cannot address a selected output outside HAVING";
const HAVING_OUTPUT: &str = "HAVING supports comparisons, null tests, in and not_in on an output";
const COMPUTED: &str = "a computed comparison takes cmp eq, ne, gt, gte, lt or lte and no \
                        expr_args";

/// Refuses a filter that a record cannot be tested against: WHERE of a read
/// or write, `when`, a subscription filter.
pub fn check_row_filter(filter: &Filter) -> Result<(), String> {
    walk_filter(filter, false)
}

/// [`check_row_filter`] for HAVING, which addresses the selected outputs.
pub fn check_having_filter(filter: &Filter) -> Result<(), String> {
    walk_filter(filter, true)
}

/// The same refusal for the `$cond` conditions inside a value.
pub fn check_value_row_forms(value: &FilterValue) -> Result<(), String> {
    walk_value(value, true)
}

/// [`check_value_row_forms`] for a value a write stores, where there is no
/// selected output either.
pub fn check_write_value_row_forms(value: &FilterValue) -> Result<(), String> {
    walk_value(value, false)
}

fn walk_filter(filter: &Filter, outputs: bool) -> Result<(), String> {
    match filter {
        Filter::And { filters } | Filter::Or { filters } => {
            filters.iter().try_for_each(|f| walk_filter(f, outputs))
        }
        Filter::Not { filter } => walk_filter(filter, outputs),
        Filter::VectorSimilarity { .. } => Err(VECTOR.to_string()),
        Filter::Eq { field, value }
        | Filter::Ne { field, value }
        | Filter::Gt { field, value }
        | Filter::Gte { field, value }
        | Filter::Lt { field, value }
        | Filter::Lte { field, value }
        | Filter::FieldEq { field, value } => {
            check_target(field, outputs, true)?;
            walk_value(value, outputs)
        }
        Filter::In { field, values } | Filter::NotIn { field, values } => {
            check_target(field, outputs, true)?;
            values.iter().try_for_each(|v| walk_value(v, outputs))
        }
        Filter::IsNull { field } | Filter::IsNotNull { field } => {
            check_target(field, outputs, true)
        }
        Filter::Contains { field, value } => {
            check_target(field, outputs, false)?;
            walk_value(value, outputs)
        }
        Filter::ContainsAny { field, values } | Filter::ContainsAll { field, values } => {
            check_target(field, outputs, false)?;
            values.iter().try_for_each(|v| walk_value(v, outputs))
        }
        Filter::Between { field, from, to } => {
            check_target(field, outputs, false)?;
            walk_value(from, outputs)?;
            walk_value(to, outputs)
        }
        Filter::Like { field, .. }
        | Filter::ILike { field, .. }
        | Filter::Regex { field, .. }
        | Filter::Exists { field }
        | Filter::NotExists { field }
        | Filter::Fts { field, .. } => check_target(field, outputs, false),
        Filter::ValueCompare { left, right, .. } => {
            walk_value(left, outputs)?;
            walk_value(right, outputs)
        }
        Filter::Computed {
            field,
            cmp,
            value,
            expr_args,
            ..
        } => {
            check_target(field, outputs, false)?;
            if !matches!(cmp.as_str(), "eq" | "ne" | "gt" | "gte" | "lt" | "lte")
                || expr_args.as_ref().is_some_and(|args| !args.is_empty())
            {
                return Err(COMPUTED.to_string());
            }
            walk_value(value, outputs)
        }
    }
}

/// `on_output`: the operator has a node that reads an output slot.
fn check_target(field: &FieldTarget, outputs: bool, on_output: bool) -> Result<(), String> {
    match field {
        FieldTarget::Source(_) => Ok(()),
        FieldTarget::Output(_) if !outputs => Err(OUTPUT.to_string()),
        FieldTarget::Output(_) if !on_output => Err(HAVING_OUTPUT.to_string()),
        FieldTarget::Output(_) => Ok(()),
        FieldTarget::RecordIdentity => Err(IDENTITY.to_string()),
    }
}

fn walk_value(value: &FilterValue, outputs: bool) -> Result<(), String> {
    match value {
        FilterValue::Array(items) => items.iter().try_for_each(|v| walk_value(v, outputs)),
        FilterValue::FnCall { call } => call.args().iter().try_for_each(|v| walk_value(v, outputs)),
        FilterValue::Expr { expr } => expr.args.iter().try_for_each(|v| walk_value(v, outputs)),
        FilterValue::Cond { cond } => {
            walk_filter(&cond.condition, outputs)?;
            walk_value(&cond.then, outputs)?;
            walk_value(&cond.or_else, outputs)
        }
        FilterValue::Null
        | FilterValue::Bool(_)
        | FilterValue::Int(_)
        | FilterValue::Float(_)
        | FilterValue::String(_)
        | FilterValue::Binary(_)
        | FilterValue::FieldRef { .. }
        | FilterValue::QueryRef { .. }
        | FilterValue::Param { .. }
        | FilterValue::LiteralDocument { .. }
        | FilterValue::LiteralKey { .. }
        | FilterValue::Reactive { .. }
        | FilterValue::Navigation { .. } => Ok(()),
    }
}
