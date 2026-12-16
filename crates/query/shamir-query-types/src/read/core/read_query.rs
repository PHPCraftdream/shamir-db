//! ReadQuery — complete read query definition.
//!
//! This is the main entry point for SDBQL SELECT queries.

use serde::{Deserialize, Serialize};

use crate::admin::types::db_ops::is_false;
use crate::filter::{Cond, Filter, FilterExpr, FilterValue, FnCall};
use crate::read::{
    FieldTarget, GroupBy, OrderBy, OutputSlot, Pagination, Select, SelectItem, Temporal,
};
use crate::TableRef;

/// Complete read query definition
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ReadQuery {
    /// Table to query (optionally qualified with repo)
    pub from: TableRef,
    /// What to select (fields, aggregations)
    #[serde(default = "default_select")]
    pub select: Select,
    /// WHERE filter
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub r#where: Option<Filter>,
    /// GROUP BY clause
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_by: Option<GroupBy>,
    /// ORDER BY clause
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order_by: Option<OrderBy>,
    /// Pagination (LIMIT/OFFSET or page-based)
    #[serde(default, skip_serializing_if = "Pagination::is_none")]
    pub pagination: Pagination,
    /// Whether to compute and return total count (expensive)
    #[serde(default, skip_serializing_if = "is_false")]
    pub count_total: bool,
    /// Temporal selector — defaults to `Latest` (today's read).
    #[serde(default, skip_serializing_if = "Temporal::is_latest")]
    pub temporal: Temporal,
    /// Opt-in: include each record's version in the result (for as_of
    /// cursors / optimistic CAS). The result-side wiring is a later
    /// slice; this is just the request flag.
    #[serde(default, skip_serializing_if = "is_false")]
    pub with_version: bool,
    /// EXPLAIN / dry-run: run only the planner (index selection, plan
    /// type) and return a plan preview WITHOUT materialising any rows.
    #[serde(default, skip_serializing_if = "is_false")]
    pub explain: bool,
}

fn default_select() -> Select {
    Select::all()
}

impl<'de> Deserialize<'de> for ReadQuery {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Repr {
            from: TableRef,
            #[serde(default = "default_select")]
            select: Select,
            #[serde(default)]
            r#where: Option<Filter>,
            #[serde(default)]
            group_by: Option<GroupBy>,
            #[serde(default)]
            order_by: Option<OrderBy>,
            #[serde(default)]
            pagination: Pagination,
            #[serde(default)]
            count_total: bool,
            #[serde(default)]
            temporal: Temporal,
            #[serde(default)]
            with_version: bool,
            #[serde(default)]
            explain: bool,
        }
        let repr = Repr::deserialize(deserializer)?;
        let query = ReadQuery {
            from: repr.from,
            select: repr.select,
            r#where: repr.r#where,
            group_by: repr.group_by,
            order_by: repr.order_by,
            pagination: repr.pagination,
            count_total: repr.count_total,
            temporal: repr.temporal,
            with_version: repr.with_version,
            explain: repr.explain,
        };
        validate_output_slots(&query).map_err(serde::de::Error::custom)?;
        Ok(query)
    }
}

fn visible_output_slots(
    select: &Select,
    group_by: Option<&GroupBy>,
) -> Result<Vec<OutputSlot>, &'static str> {
    let mut visible: Vec<OutputSlot> = Vec::new();
    for item in &select.items {
        let alias = match item {
            SelectItem::All => continue,
            SelectItem::Field { alias, .. }
            | SelectItem::Aggregate { alias, .. }
            | SelectItem::CountAll { alias }
            | SelectItem::AggregateFn { alias, .. }
            | SelectItem::Function { alias, .. }
            | SelectItem::Expression { alias, .. } => *alias,
        };
        if !visible.contains(&alias) {
            visible.push(alias);
        }
    }
    if let Some(group) = group_by {
        // Expected group output slots: in field order, each grouped field
        // reuses the alias of a matching selected `Field` item with an equal
        // `FieldTarget::Source(path)`, or a fresh slot allocated after the
        // select items. Group slots are visible to HAVING/ORDER BY but do not
        // themselves require a preexisting select slot.
        let mut expected: Vec<OutputSlot> = Vec::with_capacity(group.fields.len());
        let mut next = select.items.len() as u64;
        for field in &group.fields {
            let slot = select
                .items
                .iter()
                .find_map(|item| match item {
                    SelectItem::Field { path, alias }
                        if matches!(path, FieldTarget::Source(p) if p == field) =>
                    {
                        Some(*alias)
                    }
                    _ => None,
                })
                .unwrap_or_else(|| {
                    let slot = OutputSlot(next);
                    next += 1;
                    slot
                });
            expected.push(slot);
            if !visible.contains(&slot) {
                visible.push(slot);
            }
        }
        if group.output_slots != expected {
            return Err("GroupBy output_slots do not match the expected slot assignment");
        }
    }
    Ok(visible)
}

fn check_target(target: &FieldTarget, allowed: Option<&[OutputSlot]>) -> Result<(), &'static str> {
    if let FieldTarget::Output(slot) = target {
        match allowed {
            None => return Err("WHERE cannot reference output slots"),
            Some(visible) if !visible.contains(slot) => {
                return Err("output slot is not visible in this clause")
            }
            Some(_) => {}
        }
    }
    Ok(())
}

fn check_value(value: &FilterValue, allowed: Option<&[OutputSlot]>) -> Result<(), &'static str> {
    match value {
        FilterValue::Null
        | FilterValue::Bool(_)
        | FilterValue::Int(_)
        | FilterValue::Float(_)
        | FilterValue::Binary(_)
        | FilterValue::String(_)
        | FilterValue::Param { .. }
        | FilterValue::LiteralKey { .. }
        | FilterValue::LiteralDocument { .. } => Ok(()),
        FilterValue::Array(values) => {
            for value in values {
                check_value(value, allowed)?;
            }
            Ok(())
        }
        FilterValue::FieldRef { path } => check_target(path, allowed),
        FilterValue::QueryRef { .. }
        | FilterValue::Navigation { .. }
        | FilterValue::FnCall {
            call: FnCall::Simple(_),
        } => Ok(()),
        FilterValue::FnCall {
            call: FnCall::Complex { args, .. },
        } => {
            for value in args {
                check_value(value, allowed)?;
            }
            Ok(())
        }
        FilterValue::Expr { expr } => {
            let FilterExpr { args, .. } = expr;
            for value in args {
                check_value(value, allowed)?;
            }
            Ok(())
        }
        FilterValue::Cond { cond } => {
            let Cond {
                condition,
                then,
                or_else,
            } = cond.as_ref();
            check_filter(condition, allowed)?;
            check_value(then, allowed)?;
            check_value(or_else, allowed)
        }
    }
}

fn check_filter(filter: &Filter, allowed: Option<&[OutputSlot]>) -> Result<(), &'static str> {
    match filter {
        Filter::Eq { field, value }
        | Filter::Ne { field, value }
        | Filter::Gt { field, value }
        | Filter::Gte { field, value }
        | Filter::Lt { field, value }
        | Filter::Lte { field, value }
        | Filter::FieldEq { field, value }
        | Filter::Contains { field, value } => {
            check_target(field, allowed)?;
            check_value(value, allowed)
        }
        Filter::Like { field, .. }
        | Filter::ILike { field, .. }
        | Filter::Regex { field, .. }
        | Filter::IsNull { field }
        | Filter::IsNotNull { field }
        | Filter::Exists { field }
        | Filter::NotExists { field }
        | Filter::Fts { field, .. }
        | Filter::VectorSimilarity { field, .. } => check_target(field, allowed),
        Filter::Computed { field, expr_args } => {
            check_target(field, allowed)?;
            if let Some(args) = expr_args {
                for value in args {
                    check_value(value, allowed)?;
                }
            }
            Ok(())
        }
        Filter::In { field, values }
        | Filter::NotIn { field, values }
        | Filter::ContainsAny { field, values }
        | Filter::ContainsAll { field, values } => {
            check_target(field, allowed)?;
            for value in values {
                check_value(value, allowed)?;
            }
            Ok(())
        }
        Filter::Between { field, from, to } => {
            check_target(field, allowed)?;
            check_value(from, allowed)?;
            check_value(to, allowed)
        }
        Filter::And { filters } | Filter::Or { filters } => {
            for filter in filters {
                check_filter(filter, allowed)?;
            }
            Ok(())
        }
        Filter::Not { filter } => check_filter(filter, allowed),
        Filter::ValueCompare { left, right, .. } => {
            check_value(left, allowed)?;
            check_value(right, allowed)
        }
    }
}

fn validate_output_slots(query: &ReadQuery) -> Result<(), &'static str> {
    if let Some(filter) = &query.r#where {
        check_filter(filter, None)?;
    }
    let visible = visible_output_slots(&query.select, query.group_by.as_ref())?;
    if let Some(having) = query
        .group_by
        .as_ref()
        .and_then(|group| group.having.as_ref())
    {
        check_filter(having, Some(&visible))?;
    }
    if let Some(order_by) = &query.order_by {
        for item in &order_by.items {
            check_target(&item.field, Some(&visible))?;
        }
    }
    Ok(())
}

impl ReadQuery {
    /// Create a new query for the given table (default repo "main")
    pub fn new(table: impl Into<String>) -> Self {
        ReadQuery {
            from: TableRef::new(table),
            select: Select::all(),
            r#where: None,
            group_by: None,
            order_by: None,
            pagination: Pagination::None,
            count_total: false,
            temporal: Temporal::Latest,
            with_version: false,
            explain: false,
        }
    }

    /// Create a new query with explicit repo
    pub fn with_repo(repo: impl Into<String>, table: impl Into<String>) -> Self {
        ReadQuery {
            from: TableRef::with_repo(repo, table),
            select: Select::all(),
            r#where: None,
            group_by: None,
            order_by: None,
            pagination: Pagination::None,
            count_total: false,
            temporal: Temporal::Latest,
            with_version: false,
            explain: false,
        }
    }

    pub fn select(mut self, select: Select) -> Self {
        self.select = select;
        self
    }

    pub fn filter(mut self, filter: Filter) -> Self {
        self.r#where = Some(filter);
        self
    }

    pub fn group_by(mut self, group: GroupBy) -> Self {
        self.group_by = Some(group);
        self
    }

    pub fn order_by(mut self, order: OrderBy) -> Self {
        self.order_by = Some(order);
        self
    }

    pub fn limit(mut self, limit: u64) -> Self {
        match &mut self.pagination {
            Pagination::LimitOffset { limit: l, .. } => *l = Some(limit),
            _ => {
                self.pagination = Pagination::LimitOffset {
                    limit: Some(limit),
                    offset: 0,
                };
            }
        }
        self
    }

    pub fn offset(mut self, offset: u64) -> Self {
        match &mut self.pagination {
            Pagination::LimitOffset { offset: o, .. } => *o = offset,
            _ => {
                self.pagination = Pagination::LimitOffset {
                    limit: None,
                    offset,
                };
            }
        }
        self
    }

    pub fn pagination(mut self, pagination: Pagination) -> Self {
        self.pagination = pagination;
        self
    }

    pub fn count_total(mut self, count: bool) -> Self {
        self.count_total = count;
        self
    }
}
