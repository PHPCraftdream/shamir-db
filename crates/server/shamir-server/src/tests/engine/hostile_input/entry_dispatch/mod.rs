//! Hostile-input coverage for the native DB dispatch entrance
//! (`engine/db_handler/handler/core.rs:556` `handle_with_request_id`, the
//! SAME execution REST and token WebSocket reach) (#2188).
//!
//! Seeds come from the crate's own named request encoder
//! (`rmp_serde::to_vec_named` of a real `DbRequest::Execute` built with
//! `shamir_query_builder`), the pattern of
//! `engine/db_handler/tests/misc/invalid_request_tests.rs`. Caps cited:
//! `shamir_query_types::validate_request_alias_caps` before decode
//! (`core.rs:559`); the decode gate counts only accepted requests
//! (`decoded_request_count`, `core.rs:568`).
//!
//! Watchdog note: async cases run under a two-second deadline and the deep
//! nesting case runs on a worker thread sized from the documented
//! per-level debug recursion budget (`dispatch_fuzz_tests.rs`), whose
//! completion is awaited through an external 20-second `recv_timeout`
//! watchdog, so the bound is
//! derived from the decode work; none of these deadlines can preempt a CPU
//! loop that never awaits, and the deep worker thread cannot be forcibly
//! cancelled after an expiry (disclosed at the case).
//!
//! Allocation: no counting allocator; no test binary in this crate declares
//! a `#[global_allocator]` (only `src/main.rs`, the binary, has one).

#[path = "support.rs"]
mod support;

#[path = "dispatch_fuzz_tests.rs"]
mod dispatch_fuzz_tests;
