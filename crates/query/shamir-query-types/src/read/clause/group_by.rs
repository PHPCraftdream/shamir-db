//! GroupBy — GROUP BY clause.

use serde::{Deserialize, Serialize};

use crate::filter::Filter;
use crate::read::{IdPath, OutputSlot};

/// GROUP BY clause
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GroupBy {
    /// Fields to group by
    pub fields: Vec<IdPath>,
    /// HAVING filter (applied after grouping)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub having: Option<Filter>,
    /// Output slots aligned one-to-one with grouping fields.
    #[serde(default)]
    pub output_slots: Vec<OutputSlot>,
}

impl GroupBy {
    pub fn new(fields: impl IntoIterator<Item = IdPath>) -> Self {
        GroupBy {
            fields: fields.into_iter().collect(),
            output_slots: Vec::new(),
            having: None,
        }
    }

    pub fn having(mut self, filter: Filter) -> Self {
        self.having = Some(filter);
        self
    }

    pub fn having_opt(mut self, filter: Option<Filter>) -> Self {
        self.having = filter;
        self
    }
}
