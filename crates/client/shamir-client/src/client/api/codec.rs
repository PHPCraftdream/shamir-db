//! The single sniffing reply-decode entry and the codec-aware request
//! encode entry for the DB wire bodies (wire-dict-3, client side).
//!
//! Both entries are crate-internal. The reply entry sniffs the root
//! (`sniff_root`) and dispatches to exactly one decoder. Each reply path
//! performs exactly one whole-body structural walk before recursive
//! decoding: the named paths through [`decode_db_response_strict`]'s
//! depth-bounded scanner (which keeps the `DbResponse` string-`kind`
//! refusal), the numeric path through the shared `walk_raw_body` cursor.
//! There is no retry between codecs.

use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::wire::preflight::raw_cursor::walk_raw_body;
use shamir_query_types::wire::preflight::{sniff_root, BodyCodec};
use shamir_query_types::wire::{DbRequest, DbResponse};

use crate::client::api::request::encode_named_into;
use crate::error::{decode_db_response_strict, strict_walk_refusal, ClientError};

/// Decode a reply body into a typed `DbResponse` and the codec it was
/// written in.
///
/// All failures map into the existing [`ClientError`] variants; no new
/// variant was needed. A sniff failure does not produce a synthetic error:
/// the body is decoded by the legacy named decoder, which either returns the
/// exact pre-split error or the exact pre-split accepted value.
pub(crate) fn decode_db_response(body: &[u8]) -> Result<(DbResponse, BodyCodec), ClientError> {
    match sniff_root(body) {
        // Sniff-failure path: an unclassifiable body is decoded by the strict
        // named decoder (the same one every application peer uses), whose
        // error is returned verbatim; if it accepts, the body is treated as
        // Named. Either way this is terminal — no retry under the other
        // codec — so unclassifiable bodies never reach `wire_decode`.
        Err(_) => Ok((decode_db_response_strict(body)?, BodyCodec::Named)),
        Ok(BodyCodec::Named) => {
            // The strict named path of the application peers: one whole-body
            // depth-bounded scan, exact consumption, and the string-`kind`
            // refusal of the DbResponse discriminator.
            Ok((decode_db_response_strict(body)?, BodyCodec::Named))
        }
        Ok(BodyCodec::Numeric) => {
            // No fallback: a numeric failure is terminal. One whole-body
            // bounded raw walk enforces depth, truncation, malformed markers
            // and exact consumption before the recursive strict-ID decoder.
            walk_raw_body(body).map_err(strict_walk_refusal)?;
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
