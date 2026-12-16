//! Frozen byte oracles for the slot-qualified grant union (tags 9/10).
//!
//! Every literal is transcribed from report 451 §2/§1 (row named in the
//! comment) and was re-verified by hand; expected bytes are never
//! produced by the serializer under test. Grant active / refused-cap /
//! unsubscribe / max-id literals are the report's "byte corpus to freeze"
//! table, rows 1.

use crate::ops::subscription_wire::{
    decode_grant, encode_grant, SubscribeGrant, SubscriptionResultValue, UnsubscribeGrant,
    UNSUBSCRIBE_GRANT_TAG,
};
use crate::read::query_result::{QueryResultValue, QueryResultValueKind};

/// §2 incomplete marker-only shape.
const GRANT_INCOMPLETE_HEX: &str = "81098200c30101";
/// §2 row "active (n=1, sub=7)": `{9: {0: true, 1: 1, 2: 7}}`.
const GRANT_ACTIVE_HEX: &str = "81098300c301010207";
const GRANT_CAP_PREFIX_HEX: &str = "81098300c3010103";
/// §2 committed `subresultvalue-grant-cap-refusal` vector:
/// `{9: {0: true, 1: 1, 3: {0: 10}}}` — numeric WireFault, code 10
/// (internal); 11 bytes, recount 1: 81 09 | 83 | 00 c3 | 01 01 | 03 81 00 0a.
const GRANT_CAP_FAULT_HEX: &str = "81098300c301010381000a";
/// §2 row "unsubscribe 7": `{10: {0: true, 1: 7}}`.
const UNSUBSCRIBE_GRANT_HEX: &str = "810a8200c30107";
/// §2 max-id unsubscribe: sub_id = u64::MAX as an unsigned `cf`.
const UNSUBSCRIBE_MAX_HEX: &str = "810a8200c301cfffffffffffffffff";

fn hex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).expect("test hex literal"))
        .collect()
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
    // Hand-derived three-member grant: {0: true, 1: u64::MAX, 2: 7}.
    assert_eq!(max_count_bytes, hex("8300c301cfffffffffffffffff0207"));
    let max_refusal = SubscribeGrant::refused(
        u64::MAX,
        crate::wire::WireFault::code(crate::wire::WireFaultCode::Internal),
    );
    let max_refusal_bytes = rmp_serde::to_vec(&max_refusal).expect("encode max count refusal");
    // Hand-derived three-member refusal: {0: true, 1: u64::MAX, 3: {0: 10}}.
    assert_eq!(max_refusal_bytes, hex("8300c301cfffffffffffffffff0381000a"));
    let decoded_max_refusal: SubscribeGrant =
        rmp_serde::from_slice(&max_refusal_bytes).expect("decode max count refusal");
    assert_eq!(decoded_max_refusal.sources_count, u64::MAX);
    let max = encode_grant(&SubscriptionResultValue::Unsubscribe(
        UnsubscribeGrant::new(u64::MAX),
    ))
    .expect("encode max");
    assert_eq!(max, hex(UNSUBSCRIBE_MAX_HEX));
}

/// Tags 9 and 10 remain grant values when the request directs decoding.
#[test]
fn request_directed_grant_decode_keeps_tags_9_and_10() {
    assert!(matches!(
        QueryResultValue::decode(&hex(GRANT_ACTIVE_HEX), QueryResultValueKind::Grant),
        Ok(QueryResultValue::Grant(SubscriptionResultValue::Subscribe(
            _
        )))
    ));
    assert!(matches!(
        QueryResultValue::decode(&hex(UNSUBSCRIBE_GRANT_HEX), QueryResultValueKind::Grant),
        Ok(QueryResultValue::Grant(
            SubscriptionResultValue::Unsubscribe(_)
        ))
    ));
}
