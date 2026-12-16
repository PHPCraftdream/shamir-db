//! The single reply-decode entry and codec-aware request encode entry for DB
//! wire bodies (wire-dict-3, client side).

use shamir_query_types::batch::{BatchOp, BatchRequest};
use shamir_query_types::read::query_record::ProducerRole;
use shamir_query_types::read::select::SelectItem;
use shamir_query_types::wire::codec::wire_encode;
use shamir_query_types::wire::preflight::BodyCodec;
use shamir_query_types::wire::{DbRequest, DbResponse};

use crate::client::api::request::encode_named_into;
use crate::client::api::request::grant_projection::project_checked_grants;
use crate::client::subscription::{
    batch_results_span, check_reply_slots, classify_root, map_member, skip_value,
    splice_named_grant_values, CheckedSlot, ExpectedSlot, MemberKey, RootClass, SlotScanError,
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

/// Producer-directed row validation (numeric replies): re-decode every
/// returned record envelope through
/// [`QueryRecord::decode_for_producer`] against the producer role the
/// EXECUTED request declares for that op slot. The generic numeric decode
/// stays context-free (tag 22/23/24 all decode); this pass refuses a reply
/// whose row tag does not match the request's op — a typed protocol error,
/// never a silent mis-read and never a retry. Ops whose producer role is
/// not derivable (admin/DDL/subscription/…) are skipped: the shared
/// generic decode stays authoritative for them. Non-numeric replies and
/// non-batch requests are no-ops.
pub(crate) fn validate_records_for_ops(body: &[u8], batch: &BatchRequest) -> Result<(), ClientError> {
    if classify_root(body) != RootClass::NumericMap {
        return Ok(());
    }
    let Some(results) = batch_results_span(body) else {
        // No batch root / no results map: a whole-request DB error or
        // another non-batch family — decode_db_response owns it.
        return Ok(());
    };
    for (slot, entry) in batch.queries.iter() {
        let Some(role) = producer_role(&entry.op) else {
            continue;
        };
        let Some(query_result) =
            map_member(results, MemberKey::Id(slot.0)).map_err(records_refusal)?
        else {
            // Skipped / suppressed / filtered-out slot: nothing to validate.
            continue;
        };
        let Some(records) =
            map_member(query_result, MemberKey::Id(QUERY_RECORDS_ID)).map_err(records_refusal)?
        else {
            continue;
        };
        for element in raw_array_elements(records) {
            QueryRecord::decode_for_producer(element, role).map_err(|reason| {
                ClientError::Protocol(format!(
                    "op slot {} reply record does not match its producer role: {reason}",
                    slot.0
                ))
            })?;
        }
    }
    Ok(())
}

/// Numeric field id of `QueryResult::records`.
const QUERY_RECORDS_ID: u64 = 1;

/// The producer role a batch op declares for its returned row tags, where
/// it is derivable client-side. A projection read returns tag-23 rows; a
/// full (`SELECT *`) read and every DML write return tag-22 map rows.
fn producer_role(op: &BatchOp) -> Option<ProducerRole> {
    match op {
        BatchOp::Read(query) => {
            let projection = !matches!(&query.select.items[..], [SelectItem::All]);
            Some(if projection {
                ProducerRole::Projection
            } else {
                ProducerRole::Full
            })
        }
        BatchOp::Insert(_) | BatchOp::Update(_) | BatchOp::Set(_) | BatchOp::Delete(_) => {
            Some(ProducerRole::Dml)
        }
        _ => None,
    }
}

fn records_refusal(_: SlotScanError) -> ClientError {
    ClientError::Protocol(
        "reply record validation refused: malformed numeric reply body".to_owned(),
    )
}

/// Iterate the elements of a raw MessagePack array span, returning each
/// element's borrowed bytes. Truncated or non-array spans yield nothing
/// (the subsequent typed decode owns the refusal for those shapes).
fn raw_array_elements(span: &[u8]) -> Vec<&[u8]> {
    let count: usize = match span.first() {
        Some(&marker @ 0x90..=0x9f) => usize::from(marker & 0x0f),
        Some(0xdc) if span.len() >= 3 => {
            usize::from(span[1]) << 8 | usize::from(span[2])
        }
        Some(0xdd) if span.len() >= 5 => {
            (usize::from(span[1]) << 24)
                | (usize::from(span[2]) << 16)
                | (usize::from(span[3]) << 8)
                | usize::from(span[4])
        }
        _ => return Vec::new(),
    };
    let mut rest = &span[1 + header_extra(span.first().unwrap())..];
    let mut elements = Vec::with_capacity(count);
    for _ in 0..count {
        let Ok(consumed) = skip_value(rest, 1) else {
            return Vec::new();
        };
        elements.push(&rest[..consumed]);
        rest = &rest[consumed..];
    }
    elements
}

/// Bytes between the array marker and its element count (0 for fixarray,
/// 1 for array16, 3 for array32).
fn header_extra(marker: &u8) -> usize {
    match marker {
        0xdc => 1,
        0xdd => 3,
        _ => 0,
    }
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
