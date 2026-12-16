//! The two grant projections as separate oracles: the typed numeric u64
//! access (exact, routing-width safe) and the legacy named local bytes at
//! the addon boundary, including the historical high-id cast as a
//! compatibility fixture. Plus the additive typed inner decoder over the
//! raw push `data` bin.

use shamir_query_types::subscription_wire::{
    decode_grant, decode_subscription_data, CheckedGrant, SubscribeGrant, SubscriptionData,
    SubscriptionDataOp, UnsubscribeGrant,
};
use shamir_query_types::write::DVal;

fn hex_bytes(s: &str) -> Vec<u8> {
    let clean: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    (0..clean.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&clean[i..i + 2], 16).expect("test hex literal"))
        .collect()
}

/// The local named splice projection the client really produces
/// (`grant_splice::named_bytes`), for byte-exact assertions.
fn named_bytes(grant: &CheckedGrant) -> Vec<u8> {
    super::super::grant_splice::named_bytes(grant).expect("named projection encode")
}

/// Projection 1 — numeric access: the typed grant keeps the id an exact
/// unsigned u64 (7, and the routing-width 2^53+1), never a cast.
#[test]
fn numeric_projection_keeps_exact_u64_ids() {
    let value = decode_grant(&hex_bytes("81098300c301010207")).expect("active grant");
    let shamir_query_types::subscription_wire::SubscriptionResultValue::Subscribe(grant) = value
    else {
        panic!("expected tag 9");
    };
    assert_eq!(grant.sub, Some(7));

    // sub encoded as uint64 `cf` + 8 bytes (the shared routing-width
    // vector encoding); the old 9-byte `ce` run was a malformed literal.
    let value = decode_grant(&hex_bytes("81098300c3010102cf0020000000000001")).expect("big grant");
    let shamir_query_types::subscription_wire::SubscriptionResultValue::Subscribe(grant) = value
    else {
        panic!("expected tag 9");
    };
    assert_eq!(
        grant.sub,
        Some(0x0020_0000_0000_0001),
        "decoded sub={:?}, expected 0x0020000000000001",
        grant.sub
    );

    let value = decode_grant(&hex_bytes("810a8200c301cfffffffffffffffff")).expect("max unsub");
    let shamir_query_types::subscription_wire::SubscriptionResultValue::Unsubscribe(grant) = value
    else {
        panic!("expected tag 10");
    };
    assert_eq!(grant.sub_id, u64::MAX);
}

/// Projection 2 — named local bytes: the local named splice projection
/// (`grant_splice::named_bytes`) for the same input is byte-exact
/// (§1 named grant twin with sub 7).
#[test]
fn named_projection_is_byte_exact() {
    let bytes = named_bytes(&CheckedGrant::Subscribe(SubscribeGrant::granted(1, 7)));
    assert_eq!(
        bytes,
        hex_bytes(
            "83b2737562736372697074696f6e5f6772616e74c3ad736f75726365735f636f756e7401a373756207"
        ),
        "named subscribe grant bytes"
    );
    let bytes = named_bytes(&CheckedGrant::Unsubscribe(UnsubscribeGrant::new(7)));
    // §1 unsubscribe literal, byte for byte.
    assert_eq!(
        bytes,
        hex_bytes("82b1756e7375627363726962655f6772616e74c3a67375625f696407"),
        "named unsubscribe grant bytes"
    );
}

/// High-id legacy fixture: at the named splice boundary the historical
/// `as i64` cast is preserved (-1 for u64::MAX) while the numeric
/// projection keeps the exact u64 — the two projections stay separate.
#[test]
fn high_id_cast_is_a_named_boundary_fixture_only() {
    let bytes = named_bytes(&CheckedGrant::Unsubscribe(UnsubscribeGrant::new(u64::MAX)));
    assert_eq!(
        bytes,
        hex_bytes("82b1756e7375627363726962655f6772616e74c3a67375625f6964ff"),
        "named high-id cast"
    );
    let bytes = named_bytes(&CheckedGrant::Subscribe(SubscribeGrant::granted(
        1,
        u64::MAX,
    )));
    assert_eq!(
        bytes,
        hex_bytes(
            "83b2737562736372697074696f6e5f6772616e74c3ad736f75726365735f636f756e7401a3737562ff"
        ),
        "named subscribe high-id cast"
    );
}

/// The additive typed inner decoder: the §2 Records / present-nil /
/// Keys vectors decode with exact fields.
#[test]
fn typed_inner_decoder_decodes_the_section2_vectors() {
    let data = decode_subscription_data(&hex_bytes("81008500a57573657273010002a16b032a0407"))
        .expect("records put");
    let SubscriptionData::Records(record) = data else {
        panic!("expected records");
    };
    assert_eq!(record.table, "users");
    assert_eq!(record.op, SubscriptionDataOp::Put);
    assert_eq!(record.commit_version, 7);
    assert!(matches!(record.value, Some(DVal::Int(42))));

    let data = decode_subscription_data(&hex_bytes("81008500a57573657273010002a16b03c00407"))
        .expect("records present-nil");
    let SubscriptionData::Records(record) = data else {
        panic!("expected records");
    };
    assert!(matches!(record.value, Some(DVal::Null)), "present nil kept");

    let data = decode_subscription_data(&hex_bytes("81018400a57573657273010102a16b0309"))
        .expect("keys delete");
    let SubscriptionData::Keys(record) = data else {
        panic!("expected keys");
    };
    assert_eq!(record.table, "users");
    assert_eq!(record.op, SubscriptionDataOp::Delete);
    assert_eq!(record.commit_version, 9);
}

/// The additive decoder stays strict: empty bin, trailing bytes, unknown
/// tags and reactive shapes are refused or discriminated, never emptied.
#[test]
fn typed_inner_decoder_refusals_and_reactive_shapes() {
    assert!(decode_subscription_data(&[]).is_err(), "empty bin");
    let mut trailing = hex_bytes("81008500a57573657273010002a16b032a0407");
    trailing.push(0x00);
    assert!(
        decode_subscription_data(&trailing).is_err(),
        "trailing byte"
    );
    assert!(
        decode_subscription_data(&hex_bytes("8104c0")).is_err(),
        "unknown tag 4"
    );

    let data = decode_subscription_data(&hex_bytes("8102840007018002900405")).expect("reactive ok");
    let SubscriptionData::ReactiveSuccess(response) = data else {
        panic!("expected reactive success");
    };
    assert_eq!(response.results.len(), 0);
    assert_eq!(response.execution_time_us, 5);

    let data = decode_subscription_data(&hex_bytes("810381000a")).expect("reactive error");
    let SubscriptionData::ReactiveError(error) = data else {
        panic!("expected reactive error");
    };
    assert_eq!(
        error.error,
        shamir_query_types::wire::WireFault::code(
            shamir_query_types::wire::WireFaultCode::Internal
        )
    );
}
