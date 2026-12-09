//! `InsertOp.on_conflict` — atomic get-or-create configuration.

use serde::{Deserialize, Serialize};

/// Conflict handling for [`InsertOp`](crate::write::InsertOp).
///
/// `target` names the columns of a unique index (or a declarative unique
/// field) of the target table; `action` says what to do when a row with the
/// same target values already exists. JSON shape:
/// `"on_conflict": {"target": ["name"], "action": "select"}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InsertConflict {
    /// Unique-index columns this conflict clause is keyed on. Must be
    /// non-empty, duplicate-free, and exactly match a unique index or a
    /// unique schema field of the table.
    pub target: Vec<String>,

    /// What to do when a row with the same target values already exists.
    pub action: ConflictAction,
}

/// What to do on a unique-key conflict during insert.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ConflictAction {
    /// Return the existing row instead of inserting a new one (atomic
    /// get-or-create).
    Select,
}
