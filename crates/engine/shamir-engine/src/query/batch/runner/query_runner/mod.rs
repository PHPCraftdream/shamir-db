//! Batch query executor — `QueryRunner` and supporting free functions.
//!
//! Executes a BatchPlan stage by stage, passing results between
//! dependent queries via FilterContext::resolved_refs.

mod arms_read;
mod arms_write;
mod fk_isolation;
mod helpers;
mod nested;
mod runner;

// #2196: `retry_on_unique_violation` is `pub(in crate::query::batch)` in
// `fk_isolation` and is re-exported here at that same bounded visibility so
// the decision-table tests in the separate `batch::tests` folder compile
// legally.
#[cfg(test)]
pub(in crate::query::batch) use fk_isolation::{
    implicit_tx_isolation_for_fk_parent, require_footprint_if_fk_child, retry_on_unique_violation,
    FkParentOpKind,
};
pub(in crate::query::batch) use helpers::{
    abort_reason, build_resolved_refs, resolve_skip, skip_or_abort, skipped_query_result,
};
#[cfg(test)]
pub(crate) use helpers::{effective_max_iterations, ABSOLUTE_MAX_FOR_EACH_ITERATIONS};
pub use runner::QueryRunner;

#[cfg(test)]
pub(crate) use fk_isolation::FkRoleDecisionHook;
#[cfg(test)]
pub(crate) use fk_isolation::{
    TEST_CHILD_PRE_ROLE_DECISION_HOOK, TEST_PARENT_PRE_ROLE_DECISION_HOOK,
};
#[cfg(test)]
pub(in crate::query::batch) use runner::execute_single_impl;
