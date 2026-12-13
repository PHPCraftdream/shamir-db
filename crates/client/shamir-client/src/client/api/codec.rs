//! The single reply-decode entry and codec-aware request encode entry for DB
//! wire bodies (wire-dict-3, client side).

use shamir_query_types::wire::codec::wire_encode;
use shamir_query_types::wire::preflight::BodyCodec;
use shamir_query_types::wire::{DbRequest, DbResponse};

use crate::client::api::request::encode_named_into;
use crate::client::api::request::grant_projection::project_checked_grants;
use crate::client::subscription::{
    check_reply_slots, splice_named_grant_values, CheckedSlot, ExpectedSlot,
};
use crate::error::{reply_decode_refusal, ClientError};

/// Decode a reply body into a typed `DbResponse` and the codec it was
/// written in. Classification, full-body depth validation and decoding all
/// happen at the shared peer-byte boundary.
pub(crate) fn decode_db_response(body: &[u8]) -> Result<(DbResponse, BodyCodec), ClientError> {
    shamir_query_types::wire::preflight::decode_db_response(body).map_err(reply_decode_refusal)
}

/// The expected-slot reader, installed BEFORE general DB projection: the
/// request-derived subscription slots are enforced against the raw reply
/// body first (refusals surface as typed protocol errors and never retry
/// the write), then every CHECKED grant's value slot is spliced to its
/// named projection bytes (the generic numeric decode accepts only
/// string-keyed `Value` maps there), the ordinary decode path runs, and
/// the typed values are set at their designated aliases only. The exact
/// ids come back in the `CheckedSlot` list — never through the lossy
/// named integer. Whole-request DB errors fall through unchanged.
pub(crate) fn decode_db_response_checked(
    body: &[u8],
    expected: &[ExpectedSlot],
) -> Result<(DbResponse, BodyCodec, Vec<CheckedSlot>), ClientError> {
    let slots = check_reply_slots(body, expected)?;
    let body = splice_named_grant_values(body, &slots)?;
    let (mut response, codec) = decode_db_response(&body)?;
    project_checked_grants(&mut response, &slots);
    Ok((response, codec, slots))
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
