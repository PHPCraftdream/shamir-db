use std::cell::RefCell;
use std::future::Future;

use crate::query::batch::{BatchError, BatchOp, QueryEntry};
use crate::query::read::QueryResult;
use shamir_query_types::batch::{TransactionInfo, VisibilityState};
use shamir_query_types::read::query_result::QueryResultValue;

tokio::task_local! {
    static PENDING: RefCell<Vec<(String, u64, u64)>>;
}

/// Request-owned, lazily allocated only on Pending. Shared by nested bodies
/// and loop iterations; no RefCell borrow survives a suspension point.
pub(in crate::query::batch) async fn scope<T>(future: impl Future<Output = T>) -> T {
    if PENDING.try_with(|_| ()).is_ok() {
        future.await
    } else {
        PENDING.scope(RefCell::new(Vec::new()), future).await
    }
}

pub(in crate::query::batch) fn record(repo: &str, receipt: &TransactionInfo) {
    if let Some((version, floor)) = position(receipt) {
        let _ = PENDING.try_with(|pending| {
            let mut pending = pending.borrow_mut();
            if let Some(saved) = pending.iter_mut().find(|saved| saved.0 == repo) {
                saved.1 = saved.1.max(version);
                saved.2 = saved.2.min(floor);
            } else {
                pending.push((repo.to_owned(), version, floor));
            }
        });
    }
}

pub(in crate::query::batch) fn required(entry: &QueryEntry) -> Option<(u64, u64)> {
    if !matches!(&entry.op, BatchOp::Read(_)) {
        return None;
    }
    let repo = &entry.op.table_ref()?.repo;
    PENDING
        .try_with(|pending| {
            pending
                .borrow()
                .iter()
                .find(|saved| &saved.0 == repo)
                .map(|saved| (saved.1, saved.2))
        })
        .ok()
        .flatten()
}

pub(in crate::query::batch) fn failure(result: &QueryResult) -> Option<(u64, u64)> {
    match result.value.as_ref()? {
        // Structured containers recurse into child operation results.
        QueryResultValue::SubBatch(children) => children.values().find_map(|child| failure(child)),
        QueryResultValue::Loop(iterations) => iterations
            .iter()
            .find_map(|iteration| iteration.values().find_map(|child| failure(child))),
        // Wire-decoded results arrive as raw MessagePack until the request
        // resolves them; inspect the result-envelope marker there.
        QueryResultValue::Unresolved(value) => unresolved_failure(value),
        // CALL payloads are user-shaped dynamic documents, never receipts.
        QueryResultValue::Call(_) | QueryResultValue::Grant(_) => None,
    }
}

fn unresolved_failure(value: &rmpv::Value) -> Option<(u64, u64)> {
    match value {
        rmpv::Value::Array(values) => values.iter().find_map(unresolved_failure),
        rmpv::Value::Map(fields) => {
            let code = named(fields, "code");
            let commit_version = named(fields, "commit_version");
            let visible_through = named(fields, "visible_through");
            if code.and_then(rmpv::Value::as_str) == Some("visibility_dependency_pending") {
                return Some((
                    commit_version.and_then(unsigned)?,
                    visible_through.and_then(unsigned)?,
                ));
            }
            fields.iter().map(|(_, value)| value).find_map(|envelope| {
                let rmpv::Value::Map(envelope) = envelope else {
                    return None;
                };
                named(envelope, "value").and_then(unresolved_failure)
            })
        }
        _ => None,
    }
}

pub(in crate::query::batch) fn failure_result(
    position: (u64, u64),
) -> Result<QueryResult, BatchError> {
    // `VisibilityDependencyPending` has no dedicated numeric
    // `QueryResultValue` variant; keep the established wire shape (the
    // named map `to_query_value`/`rmp_serde::to_vec_named` produced) as a
    // raw `Unresolved` value with the struct's serde field names.
    let value = QueryResultValue::Unresolved(rmpv::Value::Map(vec![
        (
            rmpv::Value::from("code"),
            rmpv::Value::from("visibility_dependency_pending"),
        ),
        (
            rmpv::Value::from("commit_version"),
            rmpv::Value::from(position.0),
        ),
        (
            rmpv::Value::from("visible_through"),
            rmpv::Value::from(position.1),
        ),
    ]));
    Ok(QueryResult {
        skipped: true,
        ..QueryResult::with_value(value)
    })
}

pub(in crate::query::batch) fn has_receipt(result: &QueryResult) -> bool {
    result.receipt.is_some()
        || failure(result).is_some()
        || result.value.as_ref().is_some_and(has_nested_receipt)
}

fn has_nested_receipt(value: &QueryResultValue) -> bool {
    match value {
        QueryResultValue::SubBatch(children) => children.values().any(|child| {
            child.receipt.is_some() || child.value.as_ref().is_some_and(has_nested_receipt)
        }),
        QueryResultValue::Loop(iterations) => iterations.iter().any(|iteration| {
            iteration.values().any(|child| {
                child.receipt.is_some() || child.value.as_ref().is_some_and(has_nested_receipt)
            })
        }),
        QueryResultValue::Unresolved(value) => match value {
            rmpv::Value::Array(values) => values.iter().any(has_nested_unresolved),
            rmpv::Value::Map(aliases) => aliases.iter().map(|(_, value)| value).any(|value| {
                let rmpv::Value::Map(fields) = value else {
                    return false;
                };
                fields
                    .iter()
                    .any(|(key, _)| key.as_str() == Some("receipt"))
                    || named(fields, "value").is_some_and(has_nested_unresolved)
            }),
            _ => false,
        },
        QueryResultValue::Call(_) | QueryResultValue::Grant(_) => false,
    }
}

fn has_nested_unresolved(value: &rmpv::Value) -> bool {
    match value {
        rmpv::Value::Array(values) => values.iter().any(has_nested_unresolved),
        rmpv::Value::Map(aliases) => aliases.iter().map(|(_, value)| value).any(|value| {
            let rmpv::Value::Map(fields) = value else {
                return false;
            };
            fields
                .iter()
                .any(|(key, _)| key.as_str() == Some("receipt"))
                || named(fields, "value").is_some_and(has_nested_unresolved)
        }),
        _ => false,
    }
}

/// Nested receipts live in the existing container value, not a synthetic
/// top-level transaction. Inspect only result envelopes, never arbitrary rows.
pub(in crate::query::batch) fn pending(result: &QueryResult) -> Option<(u64, u64)> {
    result
        .receipt
        .as_ref()
        .and_then(position)
        .or_else(|| result.value.as_ref().and_then(nested))
}

fn position(receipt: &TransactionInfo) -> Option<(u64, u64)> {
    match receipt.visibility? {
        VisibilityState::Pending {
            visible_through, ..
        } => Some((receipt.commit_version?, visible_through)),
        VisibilityState::Visible => None,
    }
}

fn nested(value: &QueryResultValue) -> Option<(u64, u64)> {
    match value {
        QueryResultValue::SubBatch(children) => children.values().find_map(|child| {
            child
                .receipt
                .as_ref()
                .and_then(position)
                .or_else(|| child.value.as_ref().and_then(nested))
        }),
        QueryResultValue::Loop(iterations) => iterations.iter().find_map(|iteration| {
            iteration.values().find_map(|child| {
                child
                    .receipt
                    .as_ref()
                    .and_then(position)
                    .or_else(|| child.value.as_ref().and_then(nested))
            })
        }),
        QueryResultValue::Unresolved(value) => nested_unresolved(value),
        QueryResultValue::Call(_) | QueryResultValue::Grant(_) => None,
    }
}

fn nested_unresolved(value: &rmpv::Value) -> Option<(u64, u64)> {
    match value {
        rmpv::Value::Array(iterations) => iterations.iter().find_map(nested_unresolved),
        rmpv::Value::Map(aliases) => aliases.iter().map(|(_, value)| value).find_map(|envelope| {
            let rmpv::Value::Map(fields) = envelope else {
                return None;
            };
            if let Some(rmpv::Value::Map(receipt)) = named(fields, "receipt") {
                if let Some(rmpv::Value::Map(visibility)) = named(receipt, "visibility") {
                    if matches!(
                        named(visibility, "state").and_then(rmpv::Value::as_str),
                        Some("pending")
                    ) {
                        return Some((
                            named(receipt, "commit_version").and_then(unsigned)?,
                            named(visibility, "visible_through").and_then(unsigned)?,
                        ));
                    }
                }
            }
            named(fields, "value").and_then(nested_unresolved)
        }),
        _ => None,
    }
}

fn named<'a>(fields: &'a [(rmpv::Value, rmpv::Value)], name: &str) -> Option<&'a rmpv::Value> {
    fields
        .iter()
        .find(|(key, _)| key.as_str() == Some(name))
        .map(|(_, value)| value)
}

fn unsigned(value: &rmpv::Value) -> Option<u64> {
    value.as_u64()
}
