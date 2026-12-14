//! Numeric body-codec E2E legs (wire-dict-5 / task #238): the numeric
//! request codec runs through real sockets — native plain TCP, native
//! WebSocket, token REST (under `token/http/numeric`) and token
//! WebSocket (under `token/ws/numeric`). Every transport keeps a named
//! control next to its numeric twin, byte-level assertions where the
//! test can tap the wire, and strict-invalid / unclassifiable body
//! handling. Named behaviour must stay byte-identical; a failing leg is
//! a real finding: no weakened assertions, no ignores, and no per-test
//! codec/request retry is added anywhere here. Server boot in the
//! token-fixture legs reuses the established `token::common::boot`
//! helper, whose fixture launch carries the already-registered
//! fjall-`Locked`-only retry; nothing retried beyond that.
//!
//! The token-fixture legs live under `token/` (descendant modules) so
//! they can reach the private token fixture WITHOUT widening any
//! visibility: `matrix/token/mod.rs` stays byte-identical to base.

// `legacy/` (#354) is wired as a DESCENDANT of `numeric` (files live in
// `../legacy/`) so its legs can reach the private `native_wire` raw
// client as a child module — no visibility is widened, and
// `matrix/numeric/mod.rs` gains only this load.
#[path = "../legacy/mod.rs"]
mod legacy;

mod literal_lengths;
mod native;
mod native_wire;
mod status;
mod subscription;
mod subscription_frames;
mod wire_matrix_byte_tap;
mod wire_matrix_public;
