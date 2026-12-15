//! The `Filter` tree (WHERE/HAVING/UPDATE/DELETE) and its depth cap.

use super::value_compare_op::ValueCompareOp;
use crate::read::filter::{FilterValue, IdPath};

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
