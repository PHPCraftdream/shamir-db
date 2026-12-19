//! Per-connection orchestration — TLS accept → optional WS upgrade →
//! pre-Argon2id binding-mode check → rate-limit → SCRAM handshake under
//! Argon2 semaphore + latency padding → lockout register/reset →
//! session insert with per-user cap → request loop with
//! `dispatch_request_view` → 5s grace + audit emit on terminal events.
//!
//! This module wires every security primitive defined elsewhere in
//! `shamir-connect` (lockout, rate_limit, argon2_semaphore,
//! latency, audit_chain, ServerHandshake, dispatch_request_view).

pub mod conn_limiter;

mod handshake;
mod request_loop;
// #2203: the strict peer-frame decode helper, rehomed to connection scope
// (file stays at `token_ws/strict_decode.rs`; `#[path]` only, no new
// folder entry) so the handshake/resume/token dispatch decoder sites —
// and the replication transport's peer payload decoders — share the one
// helper. `pub(crate)` so sibling modules under `sync` (replication
// follower loop) can reach it.
mod session;
#[path = "token_ws/strict_decode.rs"]
pub(crate) mod strict_decode;
mod support;
pub mod token_ws;

// `pub(crate)` so the in-crate adapter test (`src/tests/user_state_lookup_tests`)
// can name `RedbUserStateLookup`; production use stays internal to this module.
pub(crate) use support::user_state_lookup;

#[cfg(test)]
pub(crate) use handshake::checked_query_version;
pub use handshake::handle_connection;
#[cfg(test)]
pub(crate) use handshake::handshake_budget;
pub use request_loop::request_loop;
#[cfg(test)]
pub(crate) use session::auth_ok_hints;
pub(crate) use session::in_flight_guard;
pub use session::wire;
pub use session::ConnTasks;
pub use session::ConnectionContext;
// Root re-export path for the dictionary-provider seam (delivery §5):
// `session` itself is private, so shamir-server names the trait via
// `shamir_sync::DictionaryProvider` (lib.rs re-exports through here).
pub(crate) use session::dict;
