//! Hostile-input coverage for the HTTP login route entrance
//! (`src/server/routes/login/route_handler.rs:16` `handle_login`) (#2188).
//!
//! Seeds come from the crate's own producers: the fixture encoder
//! `RequestModel` (`src/server/tests/hostile_input/support/fixture.rs:85`)
//! and the canonical msgpack producer `unauthorized_body`
//! (`src/server/service.rs:416`). Caps cited: route body limit is
//! `routes.body_limit(route).min(protocol_limit)` with 4096 for
//! `/begin` and 256 otherwise (`route_handler.rs:168-172`).
//!
//! Watchdog note: each case runs under a two-second timeout, but a timeout
//! cannot preempt a CPU loop that never awaits; every loop here is bounded
//! by construction (input length or explicit round count), so the watchdog
//! only fires at await points in the harness futures.
//!
//! Allocation: no counting allocator is added here. The test binary's only
//! allocator lives privately in the hostile_input suite's support subtree
//! and is not reachable without widening module visibility, which is not
//! allowed. The requested-byte pre-allocation oracle is source-derived
//! instead: oversized and `u32::MAX` declared Content-Lengths receive a
//! typed 413 from the route handler before the login callback runs
//! (`route_handler.rs:125-130` declared-length parse and refusal), so no
//! raw requested length is ever reserved (`route_handler.rs:177`
//! `declared.min(limit)`).

mod body_fuzz_tests;
mod support;
