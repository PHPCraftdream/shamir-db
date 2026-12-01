//! The single sniffing reply-decode entry and the codec-aware request
//! encode entry for the DB wire bodies (wire-dict-3, client side).
//!
//! Both entries are crate-internal. The reply entry sniffs the root
//! ([`sniff_root`]) and dispatches to exactly one decoder — the named form
//! keeps the strict `rmp_serde::from_slice` behaviour byte for byte, the
//! numeric form uses [`wire_decode`] — with **no retry under the other
//! codec**. A numeric reply is accepted whatever codec the request was
//! sent in.

use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::wire::preflight::{sniff_root, BodyCodec};
use shamir_query_types::wire::{DbRequest, DbResponse};

use crate::client::api::request::encode_named_into;
use crate::error::ClientError;

/// Decode a reply body into a typed `DbResponse` and the codec it was
/// written in.
///
/// All failures map into the existing [`ClientError`] variants; no new
/// variant was needed. A sniff failure does not produce a synthetic error:
/// the body is decoded by the legacy named decoder, which either returns the
/// exact pre-split error or the exact pre-split accepted value.
pub(crate) fn decode_db_response(body: &[u8]) -> Result<(DbResponse, BodyCodec), ClientError> {
    match sniff_root(body) {
        // Sniff-failure path: the legacy named-only client decoded every body
        // with `rmp_serde::from_slice::<DbResponse>`, so its exact error
        // variants and messages are preserved by delegating to that same
        // decoder here. If that decoder also rejects (e.g. the empty body),
        // its error is returned verbatim; if it accepts, the old acceptance is
        // preserved and the body is treated as Named (conservative
        // compatibility choice: the sniff-failure path is byte-for-byte the
        // pre-split behaviour, and nothing the legacy client accepted is newly
        // rejected). Either way this is terminal — no retry under the other
        // codec — so unclassifiable bodies never reach `wire_decode`.
        Err(_) => {
            let response: DbResponse = rmp_serde::from_slice(body)?;
            Ok((response, BodyCodec::Named))
        }
        Ok(BodyCodec::Named) => {
            // EXACTLY the strict path used before the codec split: same
            // decoder, same error variants and messages.
            let response: DbResponse = rmp_serde::from_slice(body)?;
            Ok((response, BodyCodec::Named))
        }
        Ok(BodyCodec::Numeric) => {
            // No fallback: a numeric body that fails strict decode is an
            // error, never a named retry.
            let response: DbResponse =
                wire_decode(body).map_err(|e| ClientError::Decode(map_strict_ids_error(e)))?;
            Ok((response, BodyCodec::Numeric))
        }
    }
}

/// Maps a strict numeric-decode failure into the existing
/// [`ClientError::Decode`] variant, preserving the typed diagnostic text.
fn map_strict_ids_error(
    e: shamir_query_types::wire::codec::strict_ids::StrictIdsError<rmp_serde::decode::Error>,
) -> rmp_serde::decode::Error {
    rmp_serde::decode::Error::Syntax(e.to_string())
}

/// Encode one `DbRequest` body into the caller's buffer under the
/// explicitly requested codec. [`BodyCodec::Named`] is the present
/// [`encode_named_into`] path byte for byte (scratch-buffer reuse and
/// allocation oracles unchanged); [`BodyCodec::Numeric`] is the shared
/// numeric [`wire_encode`] of the same typed value. No fallback between
/// codecs.
pub(crate) fn encode_request_into(
    buf: &mut Vec<u8>,
    request: &DbRequest,
    codec: BodyCodec,
) -> Result<(), ClientError> {
    match codec {
        BodyCodec::Named => encode_named_into(buf, request),
        BodyCodec::Numeric => {
            let encoded = wire_encode(request).map_err(ClientError::Encode)?;
            buf.extend_from_slice(&encoded);
            Ok(())
        }
    }
}
