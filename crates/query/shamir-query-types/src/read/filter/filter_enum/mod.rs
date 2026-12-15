//! Filter enum for WHERE, HAVING, UPDATE, DELETE clauses.

mod depth;
mod filter_deserialize;
mod filter_serialize;
mod filter_type;
mod value_compare_op;

pub use depth::{
    check_filter_depth, check_filter_depth_at, check_filter_value_depth, check_select_expr_depth,
};
pub use filter_type::{Filter, MAX_FILTER_DEPTH};
pub use value_compare_op::ValueCompareOp;
