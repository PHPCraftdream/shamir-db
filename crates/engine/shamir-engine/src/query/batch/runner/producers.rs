//! The dictionaries that name the field ids of earlier operations' results.

use shamir_query_types::batch::distinct_repos;
use shamir_query_types::read::OpSlot;
use shamir_types::core::interner::Interner;
use shamir_types::types::common::{new_map_wc, TMap};

use crate::query::batch::{BatchOp, BatchResolver, QueryEntry};
use crate::query::read::QueryResult;
use crate::table::interner_manager::InternerManager;

/// The repository whose dictionary names the result of `op`. A nested body has
/// one only when its tables share a repository.
fn producer_repo(op: &BatchOp) -> Option<String> {
    if let Some(table) = op.table_ref() {
        return Some(table.repo.clone());
    }
    let body = match op {
        BatchOp::Call(call) => return Some(call.repo.clone()),
        BatchOp::Batch(sub) => &sub.batch.queries,
        BatchOp::ForEach(each) => &each.batch.queries,
        _ => return None,
    };
    let mut repos = distinct_repos(body).into_iter();
    repos.next().filter(|_| repos.next().is_none())
}

pub(in crate::query::batch) struct Producers {
    managers: Vec<(OpSlot, InternerManager)>,
}

impl Producers {
    /// Nothing is loaded for an operation that refers to no result. A
    /// repository that does not resolve is left to the operation's own error.
    pub(in crate::query::batch) async fn load(
        queries: &TMap<OpSlot, QueryEntry>,
        resolved_refs: &TMap<OpSlot, QueryResult>,
        resolver: &dyn BatchResolver,
    ) -> Self {
        let mut managers = Vec::with_capacity(resolved_refs.len());
        for slot in resolved_refs.keys() {
            let Some(repo_name) = queries.get(slot).and_then(|entry| producer_repo(&entry.op))
            else {
                continue;
            };
            let Ok(repo) = resolver.resolve_repo(&repo_name).await else {
                continue;
            };
            if let Ok(manager) = repo.repo_interner().await {
                managers.push((*slot, manager));
            }
        }
        Self { managers }
    }

    pub(in crate::query::batch) async fn interners(&self) -> TMap<OpSlot, &Interner> {
        let mut interners = new_map_wc(self.managers.len());
        for (slot, manager) in &self.managers {
            if let Ok(interner) = manager.get().await {
                interners.insert(*slot, interner);
            }
        }
        interners
    }
}
