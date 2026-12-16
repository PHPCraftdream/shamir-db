//! Raw cursor and depth walker over MessagePack bytes — manifest shim.
//!
//! The implementation lives in the sibling `raw_cursor/` directory (cursor
//! core, storage/template walkers, numeric `FilterValue` envelopes, strict
//! payload grammars); this file preserves the tracked module path and only
//! re-exports it.
#[path = "raw_cursor/mod.rs"]
mod implementation;

pub(in crate::wire::preflight) use implementation::{
    read_frame, read_unsigned_id, skip_value, skip_value_at_depth, Frame, RawCursor,
};
pub(crate) use implementation::{
    walk_filter_value, walk_storage_value, walk_template_storage_value,
};
pub use implementation::{walk_raw_body, RawCursorError, MAX_RAW_WIRE_DEPTH};
