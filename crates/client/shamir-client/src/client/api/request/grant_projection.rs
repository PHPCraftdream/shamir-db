//! Checked-grant projection into the decoded reply: every CHECKED
//! subscription grant slot is projected into the legacy named
//! `QueryResult.value` shape at its designated alias only, so the typed
//! `BatchResponse` the caller receives carries exactly what the named
//! codec path produces (marker, `sources_count`, `sub`; a cap refusal
//! carries `error` and no `sub`; unsubscribe echoes the original id).
//! Ordinary aliases stay on the generic decode untouched; a lookalike
//! value at a non-designated alias stays data. The exact unsigned ids
//! travel out of band with the [`CheckedSlot`] list — the named
//! projection is lossy (historical `as i64` cast) and is never a source
//! of ids.

use shamir_query_types::subscription_wire::CheckedGrant;
use shamir_query_types::wire::DbResponse;
use shamir_types::types::value::QueryValue;

use crate::client::subscription::CheckedSlot;

/// Project every checked grant into `results[alias].value` of the
/// decoded batch reply (`Batch` / `TxBatch`; other roots carry no
/// designated slots). Reuses the shared `to_named_value` projections —
/// no second projection is defined here.
pub(crate) fn project_checked_grants(response: &mut DbResponse, slots: &[CheckedSlot]) {
    if slots.is_empty() {
        return;
    }
    let results = match response {
        DbResponse::Batch { response } | DbResponse::TxBatch { response } => &mut response.results,
        _ => return,
    };
    for slot in slots {
        if let Some(result) = results.get_mut(&slot.alias) {
            result.value = Some(named_value(&slot.grant));
        }
    }
}

/// The legacy named projection of one checked grant.
fn named_value(grant: &CheckedGrant) -> QueryValue {
    match grant {
        CheckedGrant::Subscribe(grant) => grant.to_named_value(),
        CheckedGrant::Unsubscribe(grant) => grant.to_named_value(),
    }
}
