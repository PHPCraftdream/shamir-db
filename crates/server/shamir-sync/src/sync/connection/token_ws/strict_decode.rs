//! STRICT-DECODERS (#2203): the crate's ONE generic strict MessagePack
//! peer-frame decode helper, shared by the connection-scope decoder sites
//! (token WebSocket dispatch, handshake/resume paths) and the replication
//! follower loop.

use serde::de::DeserializeOwned;
use shamir_connect::common::msgpack_extent;

/// Decode exactly one MessagePack value of type `T` spanning the whole
/// input.
///
/// The bounded, non-allocating, iterative extent scanner
/// (`shamir_connect::common::msgpack_extent::scan`)
/// pre-checks the shape — malformed, truncated, reserved-marker,
/// oversized or over-deep input is refused — then the ORIGINAL borrowed
/// `rmp_serde::from_slice` decodes. `rmp_serde::from_slice` alone stops
/// after the first value and silently ignores appended bytes; this
/// decoder refuses them instead. The error type is unchanged
/// (`rmp_serde::decode::Error`), so each call site's existing refusal
/// flow is preserved; valid single-value bodies behave exactly as
/// before. Soundness of the `DeserializeOwned` bound: every production
/// `T` at the call sites is an owned wire DTO (`Vec<u8>` / `String`
/// fields via `serde_bytes`); `DeserializeOwned` implies
/// `for<'de> Deserialize<'de>`, so the borrowed `from_slice` reader
/// applies.
///
/// Visibility note: `pub(crate)` is the MINIMUM that still compiles —
/// besides the connection-scope handshake/resume/token-loop sites, the
/// replication follower loop (`sync/replication/follower_loop/loop_body.rs`)
/// imports this helper (module is `pub(crate)` in `connection/mod.rs` for
/// the same reason). The `DbRequest` wrapper below stays `pub(super)`.
pub(crate) fn decode_strict<T: DeserializeOwned>(
    bytes: &[u8],
) -> Result<T, rmp_serde::decode::Error> {
    match msgpack_extent::scan(bytes) {
        Some(len) if len == bytes.len() => {}
        Some(_) => {
            return Err(rmp_serde::decode::Error::Syntax(
                "trailing bytes after the value".to_owned(),
            ));
        }
        None => {
            return Err(rmp_serde::decode::Error::Syntax(
                "malformed, truncated, oversized or over-deep value".to_owned(),
            ));
        }
    }
    rmp_serde::from_slice(bytes)
}

/// The handshake's `ResumeInit` first-frame sniff (STRICT-DECODERS
/// #2203): a frame is a resume frame only when the STRICT decoder accepts
/// it as a whole — trailing/malformed bytes refuse — AND the decoded
/// `ResumeInit` carries a non-empty `ticket`. `handshake.rs` calls this
/// exact helper, so a regression test on the helper pins the production
/// decision. MUTATION SENSITIVITY: reverting the body to a lenient
/// `rmp_serde::from_slice` (which silently ignores appended bytes) makes
/// any trailing-byte frame classify as resume and fails the
/// `resume_init_sniff_helper_refuses_trailing_byte` regression in
/// `trailing_byte_tests.rs`.
pub(crate) fn is_resume_init_frame(bytes: &[u8]) -> bool {
    matches!(
        decode_strict::<crate::connection::wire::ResumeInit>(bytes),
        Ok(r) if !r.ticket.is_empty()
    )
}

/// Token WebSocket dispatch call-site wrapper (reached from
/// `token_ws::token_loop` as `super::super::strict_decode`): unchanged
/// error type, so the token loop's existing `invalid_request` refusal is
/// preserved byte-for-byte.
pub(super) fn decode_request_strict(
    req: &[u8],
) -> Result<shamir_query_types::wire::DbRequest, rmp_serde::decode::Error> {
    decode_strict(req)
}
