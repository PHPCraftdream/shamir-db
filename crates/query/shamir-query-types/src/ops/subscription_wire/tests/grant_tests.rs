//! Frozen byte oracles for the slot-qualified grant union (tags 9/10).
//!
//! Every literal is transcribed from report 451 §2/§1 (row named in the
//! comment) and was re-verified by hand; expected bytes are never
//! produced by the serializer under test. Grant active / refused-cap /
//! unsubscribe / max-id literals are the report's "byte corpus to freeze"
//! table, rows 1.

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
/// §2 incomplete marker-only shape.
const GRANT_INCOMPLETE_HEX: &str = "81098200c30101";
/// §2 row "active (n=1, sub=7)": `{9: {0: true, 1: 1, 2: 7}}`.
const GRANT_ACTIVE_HEX: &str = "81098300c301010207";
const GRANT_CAP_PREFIX_HEX: &str = "81098300c3010103";
/// Numeric refusal with fault code 10 (internal).
const GRANT_CAP_FAULT_HEX: &str = "81098300c30101038100";
/// §2 row "unsubscribe 7": `{10: {0: true, 1: 7}}`.
const UNSUBSCRIBE_GRANT_HEX: &str = "810a8200c30107";
/// §2 max-id unsubscribe: sub_id = u64::MAX as an unsigned `cf`.
const UNSUBSCRIBE_MAX_HEX: &str = "810a8200c301cfffffffffffffffff";
/// §2 row "minimal complete Batch": DB root kind 3 (Batch) wrapping
/// `results["s"]` whose legacy numeric value slot carries the §1 named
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

/// §1 marker row: the two-pair named grant projection keeps the
/// legacy bytes (the numeric grant itself must be complete).
#[test]
fn named_grant_projection_is_byte_exact() {
    let grant = SubscribeGrant::refused(
        1,
        crate::wire::WireFault::code(crate::wire::WireFaultCode::Internal),
    );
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

/// §2 incomplete marker-only shape is refused by the typed union.
#[test]
fn incomplete_grant_marker_is_refused() {
    assert!(decode_grant(&hex(GRANT_INCOMPLETE_HEX)).is_err());
    let incomplete = SubscribeGrant {
        subscription_grant: true,
        sources_count: 1,
        sub: None,
        error: None,
    };
    assert!(encode_grant(&SubscriptionResultValue::Subscribe(incomplete.clone())).is_err());
    assert!(rmp_serde::to_vec(&incomplete).is_err());
    let direct = rmp_serde::from_slice::<SubscribeGrant>(&hex("8200c30101"));
    assert!(direct.is_err());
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

/// §2 row "refused cap=1": per-alias refusal carries the typed fault
/// and no subscription id; the exact source count is preserved.
#[test]
fn grant_cap_refusal_decodes() {
    let value = decode_grant(&hex(GRANT_CAP_FAULT_HEX)).expect("cap refusal grant");
    let SubscriptionResultValue::Subscribe(grant) = &value else {
        panic!("expected tag 9");
    };
    assert_eq!(grant.sources_count, 1);
    assert!(grant.sub.is_none());
    assert_eq!(
        grant.error.as_ref().unwrap().code,
        crate::wire::WireFaultCode::Internal
    );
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
        SubscribeGrant::refused(
            1,
            crate::wire::WireFault::code(crate::wire::WireFaultCode::Internal),
        ),
    ))
    .expect("encode refused");
    let refusal_prefix = hex(GRANT_CAP_PREFIX_HEX);
    assert!(refused.starts_with(&refusal_prefix));
    assert_eq!(refused, hex(GRANT_CAP_FAULT_HEX));
    let max_count = SubscribeGrant::granted(u64::MAX, 7);
    let max_count_bytes = rmp_serde::to_vec(&max_count).expect("encode max count success");
    assert_eq!(max_count_bytes, hex("8300c30101cfffffffffffffffff0207"));
    let max_refusal = SubscribeGrant::refused(
        u64::MAX,
        crate::wire::WireFault::code(crate::wire::WireFaultCode::Internal),
    );
    let max_refusal_bytes = rmp_serde::to_vec(&max_refusal).expect("encode max count refusal");
    assert_eq!(
        max_refusal_bytes,
        hex("8400c30101cfffffffffffffffff0381000a")
    );
    let decoded_max_refusal: SubscribeGrant =
        rmp_serde::from_slice(&max_refusal_bytes).expect("decode max count refusal");
    assert_eq!(decoded_max_refusal.sources_count, u64::MAX);
    let max = encode_grant(&SubscriptionResultValue::Unsubscribe(
        UnsubscribeGrant::new(u64::MAX),
    ))
    .expect("encode max");
    assert_eq!(max, hex(UNSUBSCRIBE_MAX_HEX));
}

/// §2 row "minimal complete Batch": the whole DB root decodes and the
/// legacy numeric value slot of alias `s` holds the named `g` bytes.
#[test]
fn minimal_batch_root_decodes_with_named_grant_slot() {
    let mut bytes = hex(MINIMAL_BATCH_HEX_PREFIX);
    bytes.extend_from_slice(&hex(NAMED_GRANT_HEX));
    bytes.extend_from_slice(&hex(MINIMAL_BATCH_HEX_SUFFIX));
    let (response, _codec) = decode_batch_root(&bytes);
    let DbResponse::Batch { response } = response else {
        panic!("expected DB root kind 3 (Batch)");
    };
    assert_eq!(response.id, Value::Int(7));
    let slot = response.results.get("s").expect("alias s");
    let Value::Map(map) = slot.value.as_ref().expect("grant value slot") else {
        panic!("expected the named pair map in the value slot");
    };
    assert_eq!(map.get("subscription_grant"), Some(&Value::Bool(true)));
    assert_eq!(map.get("sources_count"), Some(&Value::Int(1)));
    assert_eq!(response.execution_time_us, 5);
    assert!(response.results.get("missing").is_none());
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
