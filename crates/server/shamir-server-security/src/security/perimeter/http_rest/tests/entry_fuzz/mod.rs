//! Hostile-input coverage for the authenticated REST executor entrance
//! (`executor.rs` `RestHandler::execute`) (#2188).
//!
//! Seeds come from the crate's own producers: a real minted token
//! (`TokenService::create`) verified through `RestGate::authenticate`, and
//! the named request encoder pattern (`rmp_serde::to_vec_named` of a real
//! `DbRequest::Execute` built with `shamir_query_builder`). Caps cited:
//! alias caps `shamir_query_types::validate_request_alias_caps` before
//! decode (`executor.rs:236`); bucket admission before dispatch
//! (`executor.rs:259-270`).
//!
//! Watchdog note: each case runs under a two-second timeout, but a timeout
//! cannot preempt a CPU loop that never awaits; every loop here is bounded
//! by construction.
//!
//! Allocation: no counting allocator here; this test binary has no
//! `#[global_allocator]` of its own and none may be added.

mod codec_dispatch_tests;
mod http_codec_tests;
#[path = "prng.rs"]
mod prng;

#[path = "executor_fuzz_tests.rs"]
mod executor_fuzz_tests;

#[path = "support.rs"]
mod support;
