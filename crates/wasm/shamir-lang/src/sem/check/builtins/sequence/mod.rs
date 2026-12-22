//! Checks of the operations on strings, byte strings and lists.

mod calls;
mod operators;

pub(in crate::sem::check::builtins) use calls::check_sequence_call;
pub(in crate::sem::check) use operators::{check_concat, concatenates, element_type};
