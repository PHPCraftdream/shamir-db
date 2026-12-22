//! Guest helpers of the list operations. A list cell keeps its element count
//! in the aux word and the address of its 16-byte element cells in the
//! payload. Every helper builds a new region: lists are immutable.

mod join;
mod region;
mod reverse;
mod set;
mod slice;
mod sort;

pub(crate) use join::emit_list_join;
pub(crate) use reverse::emit_list_reverse;
pub(crate) use set::emit_list_set;
pub(crate) use slice::emit_list_slice;
pub(crate) use sort::{emit_sort, SortKey};
