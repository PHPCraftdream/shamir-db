//! Frozen byte oracles for the slot-qualified grant union (tags 9/10).
//!
//! Every literal is transcribed from report 451 §2/§1 (row named in the
//! comment) and was re-verified by hand; expected bytes are never
//! produced by the serializer under test. Grant marker / active /
//! refused-cap / unsubscribe / max-id literals are the report's
//! "byte corpus to freeze" table, rows 1.

use shamir_types::types::value::Value;

use crate::ops::subscription_wire::{
    decode_grant, encode_grant, SubscribeGrant, SubscriptionResultValue, UnsubscribeGrant,
    UNSUBSCRIBE_GRANT_TAG,
};
use crate::read::query_result::QueryResult;
use crate::wire::codec::wire_decode;
use crate::wire::db_message::DbResponse;

/// §1 named grant `g` — the legacy value-slot bytes (2 pairs).
const NAMED_GRANT_HEX: &str =
    "82b2737562736372697074696f6e5f6772616e74c3ad736f75726365735f636f756e7401";
/// §1 named unsubscribe grant (marker + sub_id 7).
const NAMED_UNSUBSCRIBE_HEX: &str = "82b1756e7375627363726962655f6772616e74c3a67375625f696407";
/// §2 row "Grant marker": `{9: {0: true, 1: 1}}`.
const GRANT_MARKER_HEX: &str = "81098200c30101";
/// §2 row "active (n=1, sub=7)": `{9: {0: true, 1: 1, 2: 7}}`.
const GRANT_ACTIVE_HEX: &str = "81098300c301010207";
/// §2 row "refused cap=1": error is `d92d` + the 45-byte cap message.
const GRANT_CAP_PREFIX_HEX: &str = "81098300c3010103d92d";
/// The cap refusal text (report §1 `ERR`, exactly 45 ASCII bytes).
const CAP_ERROR: &str = "subscription limit reached (1 per connection)";
/// §2 row "unsubscribe 7": `{10: {0: true, 1: 7}}`.
const UNSUBSCRIBE_GRANT_HEX: &str = "810a8200c30107";
/// §2 max-id unsubscribe: sub_id = u64::MAX as an unsigned `cf`.
const UNSUBSCRIBE_MAX_HEX: &str = "810a8200c301cfffffffffffffffff";
/// §2 row "minimal complete Batch": DB root kind 3 (Batch) wrapping
/// `results[OpSlot(0)]` whose legacy numeric value slot carries the §1 named
/// `g` bytes; BatchResponse holes 3/5/6 skipped, time 5.
const MINIMAL_BATCH_HEX_PREFIX: &str = "810381008400070181a17382019004";
/// §1 named grant `g` again, spliced into the minimal Batch slot.
const MINIMAL_BATCH_HEX_SUFFIX: &str = "02900405";

fn hex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).expect("test hex literal"))
        .collect()
}

/// §1 marker row: the two-pair named grant decodes losslessly and
/// projects back to the exact named bytes.
#[test]
fn named_grant_projection_is_byte_exact() {
    let grant = SubscribeGrant {
        subscription_grant: true,
        sources_count: 1,
        sub: None,
        error: None,
    };
    let bytes = rmp_serde::to_vec_named(&grant.to_named_value()).expect("named encode");
    assert_eq!(bytes, hex(NAMED_GRANT_HEX));
}

/// §1 unsubscribe row: the named twin keeps the original unsigned id in
/// the fixture range (7).
#[test]
fn named_unsubscribe_projection_is_byte_exact() {
    let bytes =
        rmp_serde::to_vec_named(&UnsubscribeGrant::new(7).to_named_value()).expect("named encode");
    assert_eq!(bytes, hex(NAMED_UNSUBSCRIBE_HEX));
}

/// §2 row "Grant marker": strict decode of the typed union.
#[test]
fn grant_marker_decodes() {
    let value = decode_grant(&hex(GRANT_MARKER_HEX)).expect("grant marker");
    assert_eq!(
        value,
        SubscriptionResultValue::Subscribe(SubscribeGrant {
            subscription_grant: true,
            sources_count: 1,
            sub: None,
            error: None,
        })
    );
}

/// §2 row "active (n=1, sub=7)": field ids and the assigned id.
#[test]
fn grant_active_decodes_with_sub() {
    let value = decode_grant(&hex(GRANT_ACTIVE_HEX)).expect("active grant");
    let SubscriptionResultValue::Subscribe(grant) = &value else {
        panic!("expected tag 9");
    };
    assert!(grant.subscription_grant);
    assert_eq!(grant.sources_count, 1);
    assert_eq!(grant.sub, Some(7));
    assert!(grant.error.is_none());
}

/// §2 row "refused cap=1": per-alias refusal carries the error text and
/// no subscription id.
#[test]
fn grant_cap_refusal_decodes() {
    let mut bytes = hex(GRANT_CAP_PREFIX_HEX);
    bytes.extend_from_slice(CAP_ERROR.as_bytes());
    let value = decode_grant(&bytes).expect("cap refusal grant");
    let SubscriptionResultValue::Subscribe(grant) = &value else {
        panic!("expected tag 9");
    };
    assert_eq!(grant.sources_count, 1);
    assert!(grant.sub.is_none());
    assert_eq!(grant.error.as_deref(), Some(CAP_ERROR));
}

/// §2 rows "unsubscribe 7" and max-id: tag 10 with the ORIGINAL
/// unsigned id, including u64::MAX (never the `as i64` cast).
#[test]
fn unsubscribe_grants_decode_with_unsigned_ids() {
    let value = decode_grant(&hex(UNSUBSCRIBE_GRANT_HEX)).expect("unsubscribe 7");
    assert_eq!(
        value,
        SubscriptionResultValue::Unsubscribe(UnsubscribeGrant {
            unsubscribe_grant: true,
            sub_id: 7,
        })
    );
    let value = decode_grant(&hex(UNSUBSCRIBE_MAX_HEX)).expect("unsubscribe max");
    assert_eq!(
        value,
        SubscriptionResultValue::Unsubscribe(UnsubscribeGrant {
            unsubscribe_grant: true,
            sub_id: u64::MAX,
        })
    );
    assert_eq!(UNSUBSCRIBE_GRANT_TAG, 10);
}

/// Canonical numeric encoding reproduces the frozen literals exactly.
#[test]
fn canonical_encoding_reproduces_the_corpus() {
    let active = encode_grant(&SubscriptionResultValue::Subscribe(
        SubscribeGrant::granted(1, 7),
    ))
    .expect("encode active");
    assert_eq!(active, hex(GRANT_ACTIVE_HEX));
    let refused = encode_grant(&SubscriptionResultValue::Subscribe(
        SubscribeGrant::refused(1, CAP_ERROR.to_owned()),
    ))
    .expect("encode refused");
    let mut expected = hex(GRANT_CAP_PREFIX_HEX);
    expected.extend_from_slice(CAP_ERROR.as_bytes());
    assert_eq!(refused, expected);
    let max = encode_grant(&SubscriptionResultValue::Unsubscribe(
        UnsubscribeGrant::new(u64::MAX),
    ))
    .expect("encode max");
    assert_eq!(max, hex(UNSUBSCRIBE_MAX_HEX));
}

/// §2 row "minimal complete Batch": the whole DB root decodes and the
/// legacy numeric value slot of alias `s` (the first inserted result,
/// `OpSlot(0)`) holds the named `g` bytes.
#[test]
fn minimal_batch_root_decodes_with_named_grant_slot() {
    let mut bytes = hex(MINIMAL_BATCH_HEX_PREFIX);
    bytes.extend_from_slice(&hex(NAMED_GRANT_HEX));
    bytes.extend_from_slice(&hex(MINIMAL_BATCH_HEX_SUFFIX));
    let (response, _codec) = decode_batch_root(&bytes);
    let DbResponse::Batch { response } = response else {
        panic!("expected DB root kind 3 (Batch)");
    };
    assert_eq!(response.id, 7);
    let slot = response
        .results
        .get(&crate::read::OpSlot(0))
        .expect("alias s");
    let Value::Map(map) = slot.value.as_ref().expect("grant value slot") else {
        panic!("expected the named pair map in the value slot");
    };
    assert_eq!(map.get("subscription_grant"), Some(&Value::Bool(true)));
    assert_eq!(map.get("sources_count"), Some(&Value::Int(1)));
    assert_eq!(response.execution_time_us, 5);
    assert!(response.results.get(&crate::read::OpSlot(1)).is_none());
}

/// §1 legacy numeric result row `82 01 90 04 <grant>`: the QueryResult
/// carrier itself keeps ids 1 (records) and 4 (value) with the named
/// value bytes — the value-slot DTO never replaces this carrier.
#[test]
fn legacy_numeric_query_result_carrier_keeps_named_slot() {
    let mut bytes = hex("82019004");
    bytes.extend_from_slice(&hex(NAMED_GRANT_HEX));
    let result: QueryResult = wire_decode(&bytes).expect("legacy numeric QueryResult");
    assert!(result.records.is_empty());
    let Value::Map(map) = result.value.as_ref().expect("value slot") else {
        panic!("expected the named pair map");
    };
    assert_eq!(map.get("subscription_grant"), Some(&Value::Bool(true)));
}

fn decode_batch_root(bytes: &[u8]) -> (DbResponse, &'static str) {
    let response: DbResponse = wire_decode(bytes).expect("DB root decode");
    let first = bytes.first().copied().expect("nonempty");
    let codec = if first == 0x81 { "numeric" } else { "named" };
    (response, codec)
}
