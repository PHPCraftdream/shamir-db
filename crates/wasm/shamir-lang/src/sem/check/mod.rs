mod builtins;
mod pass;

pub(crate) use pass::entry::check_scoped_with_catalog;
pub use pass::entry::{check, check_scoped, check_with_recursion};
