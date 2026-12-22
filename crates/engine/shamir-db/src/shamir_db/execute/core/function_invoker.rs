//! `FunctionInvoker` implementation for `ShamirDb`.

use crate::access::Actor;
use crate::query::batch::{BatchError, FunctionInvoker};
use crate::query::read::QueryResult;
use crate::types::common::TMap;
use shamir_query_types::read::query_result::QueryResultValue;
use shamir_query_types::read::OpSlot;

use super::super::shamir_db::ShamirDb;
use super::helpers::{filter_value_to_query_value, query_value_to_dval};
use super::scope_pin::PinnedRepos;

/// FunctionInvoker that invokes functions via `ShamirDb::invoke_function_in_db_as`.
pub(super) struct ShamirFunctionInvoker {
    pub(super) shamir: ShamirDb,
    pub(super) db_name: String,
    /// Field ids of the params and the reply belong to these dictionaries.
    pub(super) pinned: PinnedRepos,
}

#[async_trait::async_trait]
impl FunctionInvoker for ShamirFunctionInvoker {
    async fn invoke_call(
        &self,
        op: &crate::query::CallOp,
        actor: &Actor,
        resolved_refs: &TMap<OpSlot, QueryResult>,
    ) -> Result<QueryResult, BatchError> {
        // Convert positional Vec<FilterValue> params into Params, resolving
        // `$query` references against `resolved_refs` (Phase 2). Literals
        // pass through unchanged.
        //
        // Layout:
        //   - Each param at index i is stored under key "i" (positional access).
        //   - The full array is stored under key "args" as QueryValue::List.
        //
        // Guest SDK reads: `params.get("0")` for first arg, or
        // `params.get("args")` for the whole array.
        let mut params = crate::engine::function::Params::new();
        let mut args_list = Vec::with_capacity(op.params.len());
        // Load the producing repo's dictionary WITHOUT minting: the map-form
        // conversions below name field ids / resolve spellings against the
        // repo's published dictionary only.
        let db = self
            .shamir
            .get_db(&self.db_name)
            .ok_or_else(|| BatchError::QueryError {
                alias: String::new(),
                message: format!("Database '{}' not found", self.db_name),
                code: None,
            })?;
        let repo_instance =
            self.pinned
                .resolve(&db, &op.repo)
                .ok_or_else(|| BatchError::QueryError {
                    alias: String::new(),
                    message: format!("Repository '{}/{}' not found", self.db_name, op.repo),
                    code: None,
                })?;
        let interner_mgr =
            repo_instance
                .repo_interner()
                .await
                .map_err(|e| BatchError::QueryError {
                    alias: String::new(),
                    message: e.to_string(),
                    code: None,
                })?;
        let interner = interner_mgr
            .get()
            .await
            .map_err(|e| BatchError::QueryError {
                alias: String::new(),
                message: e.to_string(),
                code: None,
            })?;
        for (i, fv) in op.params.iter().enumerate() {
            let qv = filter_value_to_query_value(fv, resolved_refs, &|id: u64| {
                interner
                    .get_str(&shamir_types::core::interner::InternerKey::new(id))
                    .map(|s| s.to_string())
            });
            let key: String = i.to_string();
            params.set(key, qv.clone());
            args_list.push(qv);
        }
        params.set("args", crate::types::value::QueryValue::List(args_list));

        // The code is read from the failure that actually escapes; nothing is
        // stored outside it, so an earlier refused gateway call cannot supply
        // a code to a later unrelated failure.
        let qv = self
            .shamir
            .invoke_function_in_db_as_with_gateway_code(
                &self.db_name,
                &op.repo,
                &op.call,
                params,
                actor.clone(),
            )
            .await
            .map_err(|failure| BatchError::QueryError {
                alias: String::new(),
                message: failure.to_string(),
                code: failure.code().map(str::to_string),
            })?;

        // Map QueryValue -> QueryResult with `value` field. The conversion
        // is total for every scalar shape; a refused shape (unregistered map
        // key / set / decimal, or an out-of-range Big) escapes as a batch
        // error.
        let dval = query_value_to_dval(&qv, &|name: &str| interner.get_ind(name).map(|k| k.id()))?;
        Ok(QueryResult::with_value(QueryResultValue::Call(dval)))
    }
}
