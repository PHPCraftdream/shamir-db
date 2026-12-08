//! Hostile-input coverage for the HTTP/1 pre-auth entrance (#2145).
//!
//! Deterministic, test-only fixture encoder + xorshift PRNG; compares the
//! crate scanner (`src/framing/scanner.rs:48` `feed`, `:114` `validate_head`),
//! `GuardedIo::body_envelope` (`src/framing/guarded_io.rs:343`), the Hyper
//! HTTP/1 parser wired like `serve_inner` (`src/server/accept.rs:202`,
//! Builder caps at `:321-325`) and the body budget reservations in
//! `src/server/service.rs:186-244`. Caps cited: head 8192 bytes / 64 headers
//! defaults (`src/config.rs:54-55`), chunk-size line 128 bytes
//! (`src/framing/guarded_io.rs:373`), trailer byte/count checks
//! (`src/framing/guarded_io.rs:415,434`).
//!
//! Watchdog note: each case is wrapped in a two-second timeout, but a timeout
//! cannot preempt a CPU loop that never awaits; every loop here is bounded by
//! construction (input length or explicit round count), so the watchdog only
//! ever fires at await points in the async harnesses.

pub(super) mod support;

mod budget_tests;
mod continuation_tests;
mod edge_tests;
mod matrix_tests;
mod refusal_tests;
