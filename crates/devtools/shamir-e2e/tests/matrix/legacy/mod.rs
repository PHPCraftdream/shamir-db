//! Legacy / mixed-codec compatibility probes (issue #354, design
//! `docs/dev-artifacts/design/wire-keyword-dictionary.md` and
//! `docs/guide-docs/client-server-protocol-spec/WIRE_BODY_CODEC.md`): the
//! compatibility window in which the dual server accepts BOTH the named and
//! the numeric body while the client default stays named.
//!
//! All legs boot the real server through `crate::common::boot` and drive the
//! NATIVE decode point over a raw socket (`crate::numeric::native_wire::
//! RawNative`), so the exact request body bytes and the exact reply bytes are
//! asserted — decoded payload, not only status:
//!
//! - [`legacy_named_reply`]: the COMMITTED captured old named client body
//!   (`fixtures/captured_named_ping_body.bin`, produced by the current named
//!   encoder) gets its legacy named reply on the dual server; the fixture
//!   name is stable for the later strict-refusal / rollback rehearsal.
//! - [`mixed_codec_one_connection`]: named and numeric operations interleaved
//!   over ONE native connection never leak a codec from one message to the
//!   next (the complete inner body is classified once per message; no codec
//!   is borrowed from a handshake).
//! - [`numeric_error_code`]: a numeric request gets a numeric reply, and a
//!   numeric request's ERROR reply is classified exactly as the design says
//!   (the error code is asserted, not only that something failed).
//!
//! Only what the real server does is asserted: nothing here claims a
//! universal client error for an old server. A failing leg is a real finding:
//! no weakened assertions, no ignores, no per-test codec retry.

mod fixture;
mod legacy_named_reply;
mod mixed_codec_one_connection;
mod numeric_error_code;
