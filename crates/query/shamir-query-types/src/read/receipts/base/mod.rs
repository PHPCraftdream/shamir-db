//! Base receipt payloads and the shared numeric-wire helpers.

mod dependency_failure;
pub(crate) mod numeric_wire;
mod schema_receipt;

pub use dependency_failure::{VisibilityDependencyCode, VisibilityDependencyPending};
pub use schema_receipt::{
    DescribeTableReceipt, ListIndexesReceipt, SchemaGetReceipt, SchemaIndexEntry,
    SchemaMutationReceipt, SchemaReceiptDto, ValidatorBindingDto,
};
