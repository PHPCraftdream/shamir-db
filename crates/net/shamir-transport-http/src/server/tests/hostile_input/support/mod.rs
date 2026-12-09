//! Re-exports for the hostile-input support modules.

mod alloc_probe;
mod diag;
mod fixture;
mod parser_ref;
mod prng;

pub(crate) use alloc_probe::{allocated_bytes_during, ArmGuard};
pub(crate) use diag::case_failure;
pub(crate) use fixture::{
    first_chunk_size_line_span, head_field_count, header_value, parsed_framing,
    read_content_length, rewrite_content_length, RequestModel, CHUNKED_TWO_CHUNK_CONTROL_HEAD,
    FIXED_CONTROL_CANONICAL_BYTES,
};
pub(crate) use parser_ref::{
    drive_hyper, drive_hyper_split, drive_with_budget, ParsedOutcome, StackOutcome,
    MAX_HEADERS_USED,
};
pub(crate) use prng::Xorshift;
