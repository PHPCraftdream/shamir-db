//! Hostile-input tests for the connection dispatch consumers:
//! `handle_connection` (which dispatches into the private `run_handshake`)
//! and `run_resume` (session-scram resume fast-path).
//!
//! Both consumers run against a genuine in-memory duplex [`Framer`] pair
//! and a fully-constructed [`ConnectionContext`] (real fjall user
//! directory, session store, audit chain, resume config). Refusals are
//! observed as typed `HandshakeError` variants (`run_resume`) or as
//! dispatch observables (`handle_connection` returns `()`; the oracle is
//! "no challenge frame written, connection closed, no `auth_success` in
//! the audit chain"). A valid producer-encoded control distinguishes a
//! refusal from a broken harness in the same closure.
//!
//! Watchdog note: each case is bounded by a 2 s `tokio::time::timeout`
//! built inside the runtime. A CPU-only loop that never awaits cannot be
//! preempted by it; the timeout then fails the case with its name and the
//! input as hex. All corpora are bounded small vectors, so no megabyte
//! budget applies. No requested-byte allocator is claimed and
//! `#[global_allocator]` does not exist in `shamir-sync` (verified):
//! `MAX_PRE_AUTH_FRAME` (4 KiB, `shamir-connect/src/common/model/types.rs:109-113`)
//! caps frames at the transport reader BEFORE serde (read sites
//! `handshake.rs:773,806`, proof read `handshake.rs:297`), and the
//! `rmp_serde::from_slice` path uses the borrowed `ReadRefReader`, whose
//! `read_slice` (rmp-serde 1.3.1, `decode.rs:1105-1113`) checks a declared
//! bin length against the remaining buffer BEFORE splitting — inflated
//! declared lengths are refused without allocating. That check is GROUNDED
//! READER BEHAVIOR, not an observation of requested bytes; bound
//! assertions are therefore refusal-before-completion under the watchdog.
//! The post-auth WS token path is separately capped by
//! `MAX_WS_FRAME_SIZE` (16 MiB,
//! `shamir-transport-ws/src/framing.rs:37`), applied at the token loop
//! reader (`token_ws/token_loop.rs:245`).
//!
//! Case counts are tracked per consumer, AuthInit/proof-first and resume
//! separately: `dispatch_hostile_tests.rs` + `resume_proof_dispatch_tests.rs`
//! drive `handle_connection` (AuthInit first frame, ClientProof second
//! frame, ResumeProofInit preamble), `resume_hostile_tests.rs` drives
//! `run_resume`.
pub(crate) mod dispatch_fixture;

mod dispatch_hostile_tests;

mod resume_hostile_tests;

mod resume_proof_dispatch_tests;

mod trailing_byte_tests;
