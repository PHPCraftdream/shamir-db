//! Values handed to another scope (`bind`, call parameters): no row is read,
//! and one that cannot be resolved is an error.

use std::fmt;

use shamir_funclib::scalar_resolver::ScalarResolver;
use shamir_query_types::read::OpSlot;
use shamir_types::core::interner::Interner;
use shamir_types::types::common::TMap;
use shamir_types::types::value::{InnerValue, QueryValue};

use crate::query::batch::BatchError;
use crate::query::filter::{resolve_filter_query, FilterContext, FilterValue};
use crate::query::read::QueryResult;

/// The value of `value` in the scope `ctx` describes.
pub(in crate::query::batch) fn resolve_bound_value(
    alias: &str,
    label: fmt::Arguments<'_>,
    value: &FilterValue,
    ctx: &FilterContext<'_>,
) -> Result<QueryValue, BatchError> {
    if let FilterValue::Param { slot } = value {
        return ctx.params.get(&slot.0).cloned().ok_or_else(|| {
            BatchError::query_coded(
                alias,
                "unbound_param",
                format!("$param slot {} is not bound in the current scope", slot.0),
            )
        });
    }
    resolve_filter_query(value, &InnerValue::Null, ctx).ok_or_else(|| BatchError::QueryError {
        alias: alias.to_string(),
        message: format!("{label}: cannot resolve filter value {value:?}"),
        code: None,
    })
}

/// What the parameters of one `Call` are resolved against.
pub struct CallInputs<'a> {
    alias: &'a str,
    resolved_refs: &'a TMap<OpSlot, QueryResult>,
    params: &'a TMap<u64, QueryValue>,
    scalars: ScalarResolver,
}

impl<'a> CallInputs<'a> {
    pub fn new(
        alias: &'a str,
        resolved_refs: &'a TMap<OpSlot, QueryResult>,
        params: &'a TMap<u64, QueryValue>,
        scalars: ScalarResolver,
    ) -> Self {
        Self {
            alias,
            resolved_refs,
            params,
            scalars,
        }
    }

    /// Resolve positional parameters; `interner` is the called repo's.
    pub fn resolve(
        &self,
        values: &[FilterValue],
        interner: &Interner,
    ) -> Result<Vec<QueryValue>, BatchError> {
        let ctx = FilterContext::new(interner, self.resolved_refs)
            .with_scalars(self.scalars.clone())
            .with_params(self.params);
        values
            .iter()
            .enumerate()
            .map(|(i, value)| {
                resolve_bound_value(self.alias, format_args!("call parameter {i}"), value, &ctx)
            })
            .collect()
    }
}
