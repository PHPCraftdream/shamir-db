//! OrderBy — ORDER BY clause and related types.

use serde::{Deserialize, Serialize};

use crate::read::FieldTarget;

/// ORDER BY clause
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OrderBy {
    pub items: Vec<OrderByItem>,
}

impl OrderBy {
    pub fn new(items: impl IntoIterator<Item = OrderByItem>) -> Self {
        OrderBy {
            items: items.into_iter().collect(),
        }
    }

    /// Order by single field ascending
    pub fn asc(field: FieldTarget) -> Self {
        OrderBy {
            items: vec![OrderByItem::asc(field)],
        }
    }

    /// Order by single field descending
    pub fn desc(field: FieldTarget) -> Self {
        OrderBy {
            items: vec![OrderByItem::desc(field)],
        }
    }
}

/// Single order by item
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OrderByItem {
    pub field: FieldTarget,
    #[serde(default)]
    pub direction: OrderDirection,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nulls: Option<NullsOrder>,
}

impl OrderByItem {
    pub fn asc(field: FieldTarget) -> Self {
        OrderByItem {
            field,
            direction: OrderDirection::Asc,
            nulls: None,
        }
    }

    pub fn desc(field: FieldTarget) -> Self {
        OrderByItem {
            field,
            direction: OrderDirection::Desc,
            nulls: None,
        }
    }

    pub fn nulls_first(mut self) -> Self {
        self.nulls = Some(NullsOrder::First);
        self
    }

    pub fn nulls_last(mut self) -> Self {
        self.nulls = Some(NullsOrder::Last);
        self
    }
}

/// Sort direction
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OrderDirection {
    #[default]
    Asc,
    Desc,
}

/// NULL ordering
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NullsOrder {
    First,
    Last,
}
