//! Hostile-input coverage for the Authorization entrance
//! (`src/server/service.rs:419` `auth_header`) (#2188).
//!
//! Seeds come from the crate's own producers: the fixture encoder
//! `src/server/tests/hostile_input/support/fixture.rs` (`RequestModel`) and
//! the canonical msgpack producer `unauthorized_body`
//! (`src/server/service.rs:416`). Caps cited: `AuthHeader` cardinality
//! (`src/gate.rs:9`); the gate never interprets the bytes, so the oracle is
//! byte-exact passthrough or a typed refusal.
//!
//! Watchdog note: each case runs under a two-second timeout, but a timeout
//! cannot preempt a CPU loop that never awaits; every loop here is bounded
//! by construction (input length or explicit round count), so the watchdog
//! only fires at await points in the harness futures.
//!
//! Production entry: every case runs against the real public listener entry
//! `crate::server::accept::serve` (`src/server/accept.rs:55-82`) over a
//! loopback `TcpListener`, with a counting admission proving permit release
//! after refusals; no rebuilt duplex stack is used.
//!
//! Allocation: no counting allocator here. The hostile_input suite's
//! `support/alloc_probe.rs` already owns the single `#[global_allocator]` of
//! this test binary, and no second one may be added.

mod auth_gate_tests;
mod support;
