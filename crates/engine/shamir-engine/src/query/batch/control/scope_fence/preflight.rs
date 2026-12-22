//! The static refusals of a network request: it must declare the scope of
//! every repository whose field ids it sends, and must not replace one it uses.

use shamir_query_types::batch::{addressed_repos, field_id_repos, BatchTreeVisitor};

use crate::query::batch::{BatchError, BatchOp, BatchRequest};

/// Refuse, before anything runs, a request that sends field ids of a
/// repository it declares no scope for (`unknown_repo_scope`), or that drops
/// or renames a repository (or its database) it also addresses under a scope.
///
/// A request whose addressed repositories are all declared walks no
/// expression. Declared incarnations are checked at execution, not here.
pub fn check_field_scopes(request: &BatchRequest, db_name: &str) -> Result<(), BatchError> {
    let declared = |repo: &str| request.scopes.iter().any(|scope| scope.repo == repo);
    let targets = addressed_repos(&request.queries);

    let mut replaced = Vec::new();
    let mut database_replaced = false;
    for visit in BatchTreeVisitor::new(&request.queries) {
        match &visit.entry.op {
            BatchOp::DropRepo(op) => replaced.push(op.drop_repo.as_str()),
            BatchOp::RenameRepo(op) => {
                replaced.push(op.rename_repo.as_str());
                replaced.push(op.to.as_str());
            }
            BatchOp::DropDb(op) => database_replaced |= op.drop_db == db_name,
            BatchOp::RenameDb(op) => database_replaced |= op.rename_db == db_name,
            _ => {}
        }
    }

    let all_declared = targets.iter().all(|repo| declared(repo));
    if all_declared && replaced.is_empty() && !database_replaced {
        return Ok(());
    }

    if !all_declared {
        if let Some(repo) = field_id_repos(&request.queries)
            .into_iter()
            .find(|repo| !declared(repo))
        {
            return Err(BatchError::query_coded(
                "",
                "unknown_repo_scope",
                format!("repo '{repo}' is not present in the request scope table"),
            ));
        }
    }

    if let Some(repo) = targets
        .iter()
        .find(|repo| declared(repo) && (database_replaced || replaced.contains(repo)))
    {
        return Err(BatchError::query_coded(
            "",
            "invalid_request",
            format!("a batch must not replace repo '{repo}' while it addresses it"),
        ));
    }
    Ok(())
}
