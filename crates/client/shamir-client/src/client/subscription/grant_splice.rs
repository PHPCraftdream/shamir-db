//! Raw-body splice of CHECKED grant slots: the generic numeric
//! `DbResponse` decode accepts only string-keyed `Value` maps in a result
//! value slot, so a typed grant union (`{9: …}` / `{10: …}`) that the
//! strict slot reader CHECKED is replaced, in place, by its shared named
//! projection bytes (the exact bytes the named codec path produces).
//! Ordinary aliases and non-designated lookalike values are never
//! touched; aliases without a value slot are skipped. The exact unsigned
//! ids travel out of band in the [`CheckedSlot`] list — the named
//! projection keeps the legacy `as i64` cast and is never a source of
//! ids.

use shamir_query_types::subscription_wire::CheckedGrant;
use shamir_types::types::value::QueryValue;

use crate::error::ClientError;

use super::slot_scan::{classify_root, map_member, skip_value, MemberKey, RootClass};
use super::CheckedSlot;

/// The numeric DB-root variant ids of the batch reply families
/// (`Batch = 3`, `TxBatch = 16` in the DB response space). Mirrors the
/// slot reader.
const BATCH_ROOT_ID: u64 = 3;
const TX_BATCH_ROOT_ID: u64 = 16;
/// Numeric field id of `BatchResponse::results` / `QueryResult::value`.
const BATCH_RESULTS_ID: u64 = 1;
const QUERY_VALUE_ID: u64 = 4;

/// Replace every checked grant's value-slot span in `body` with its
/// named projection bytes, so the generic decode yields the same
/// `QueryResult.value` the named path produces. Bodies without a numeric
/// batch root (named replies, whole-request errors) are returned
/// unchanged.
pub(crate) fn splice_named_grant_values(
    body: &[u8],
    slots: &[CheckedSlot],
) -> Result<Vec<u8>, ClientError> {
    if slots.is_empty() || classify_root(body) != RootClass::NumericMap {
        return Ok(body.to_vec());
    }
    let mut patched = body.to_vec();
    for slot in slots {
        let Some((start, len)) = value_span(&patched, &slot.alias) else {
            continue;
        };
        let named = named_bytes(&slot.grant)?;
        patched.splice(start..start + len, named);
    }
    Ok(patched)
}

/// The named projection bytes of one checked grant (reuses the shared
/// `to_named_value` projection — no second projection here).
fn named_bytes(grant: &CheckedGrant) -> Result<Vec<u8>, ClientError> {
    let value: QueryValue = match grant {
        CheckedGrant::Subscribe(grant) => grant.to_named_value(),
        CheckedGrant::Unsubscribe(grant) => grant.to_named_value(),
    };
    rmp_serde::to_vec_named(&value).map_err(ClientError::Encode)
}

/// Offset and length of `results[alias].value` inside `body`; `None`
/// when the batch root, the alias or the value slot is absent.
fn value_span(body: &[u8], alias: &str) -> Option<(usize, usize)> {
    let payload = root_payload(body)?;
    let batch_response = match map_member(payload, MemberKey::Id(0)).ok().flatten() {
        Some(inner) => inner,
        None => payload,
    };
    let results = map_member(batch_response, MemberKey::Id(BATCH_RESULTS_ID))
        .ok()
        .flatten()?;
    let query_result = map_member(results, MemberKey::Str(alias)).ok().flatten()?;
    let value = map_member(query_result, MemberKey::Id(QUERY_VALUE_ID))
        .ok()
        .flatten()?;
    let len = skip_value(value, 1).ok()?;
    let start = value.as_ptr() as usize - body.as_ptr() as usize;
    Some((start, len))
}

/// The `{3|16: payload}` batch payload span of a numeric reply root.
fn root_payload(body: &[u8]) -> Option<&[u8]> {
    [BATCH_ROOT_ID, TX_BATCH_ROOT_ID]
        .into_iter()
        .find_map(|root_id| map_member(body, MemberKey::Id(root_id)).ok().flatten())
}
