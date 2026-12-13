//! Frozen byte oracles for the inner `SubscriptionData` bin union.
//!
//! Literals from report 451 §2 rows "Live Records / omitted value /
//! Keys Delete", "Snapshot Records / Keys", "Reactive success /
//! failure" and the two-layer Event row, plus §1's `c1` raw-key note.

use shamir_collections::TMap;
use shamir_types::types::value::Value;

use crate::ops::subscription_wire::{
    decode_subscription_data, encode_subscription_data, ReactiveError, SubscriptionData,
    SubscriptionDataOp, SubscriptionKeyRecord, SubscriptionRecord, KEYS_TAG, REACTIVE_ERROR_TAG,
    REACTIVE_SUCCESS_TAG, RECORDS_TAG,
};

/// §2 row "Live Records": users put k=42 v7.
const RECORDS_HEX: &str = "81008500a57573657273010002a16b032a0407";
/// §2 row "omitted value": put v3 with no value member (id 3 absent).
const RECORDS_NO_VALUE_HEX: &str = "81008400a57573657273010002a16b0403";
/// §2 present nil: id 3 present with `c0`, map stays len 5.
const RECORDS_PRESENT_NIL_HEX: &str = "81008500a57573657273010002a16b03c00407";
/// §2 row "Keys Delete" v9: four-field map, op tag 1, no value id.
const KEYS_DELETE_HEX: &str = "81018400a57573657273010102a16b0309";
/// §2 snapshot Records: value `{"_id": "k"}`, commit_version 0.
const SNAPSHOT_RECORDS_HEX: &str = "81008500a57573657273010002a16b0381a35f6964a16b0400";
/// §2 snapshot Keys: four-field map with version 0.
const SNAPSHOT_KEYS_HEX: &str = "81018400a57573657273010002a16b0300";
/// §2 reactive success: bare BatchResponse `{0:7, 1:{}, 2:[], 4:5}`.
const REACTIVE_SUCCESS_HEX: &str = "8102840007018002900405";
/// §2 reactive failure: `{3: {0: "x"}}`.
const REACTIVE_ERROR_HEX: &str = "81038100a178";
/// §1: a raw key `[c1]` rides as the hex TEXT `c1` (`a26331`).
const HEX_KEY_FRAGMENT_HEX: &str = "a26331";
/// §2 populated reactive parity: the committed 60-byte BatchResponse
/// body decodes and re-encodes byte-exact under variant 2 (the exact
/// 60 bytes of `G::BATCH_RESPONSE_NUMERIC`, not its 64-byte DB wrapper).
#[test]
fn populated_reactive_parity_is_sixty_bytes() {
    let mut full = vec![0x81, REACTIVE_SUCCESS_TAG as u8];
    full.extend_from_slice(&hex(REACTIVE_SUCCESS_BODY_HEX));
    assert_eq!(full.len(), 2 + BATCH_RESPONSE_NUMERIC_LEN);
    let data = decode_subscription_data(&full).expect("populated reactive success");
    let SubscriptionData::ReactiveSuccess(response) = &data else {
        panic!("expected variant 2");
    };
    let alias = response.results.get("u").expect("alias u");
    assert!(alias.records.is_empty());
    assert_eq!(encode_subscription_data(&data).expect("re-encode"), full);
}

/// §2 two-layer Event: the bin payload is the complete 19-byte
/// `SubscriptionData` root (not the 17-byte bare record map).
#[test]
fn two_layer_event_bin_is_the_full_union_root() {
    let mut bin = hex(RECORDS_HEX);
    assert_eq!(bin.len(), 19);
    let mut frame = hex(TWO_LAYER_EVENT_PREFIX_HEX);
    frame.append(&mut bin);
    assert_eq!(&frame[10..12], &[0xc4, 0x13]);
    let data = decode_subscription_data(&frame[12..]).expect("bin payload");
    assert!(matches!(data, SubscriptionData::Records(_)));
}

/// §1 raw-key note: the storage key `[c1]` rides as the hex TEXT `c1`
/// (`a26331`), never as a bin or a truncated number.
#[test]
fn raw_key_rides_as_hex_text() {
    let record = SubscriptionRecord {
        table: "users".to_owned(),
        op: SubscriptionDataOp::Put,
        key: Value::Str("c1".to_owned()),
        value: Some(Value::Int(2)),
        commit_version: 3,
    };
    let bytes = encode_subscription_data(&SubscriptionData::Records(record)).expect("encode");
    let needle = hex(HEX_KEY_FRAGMENT_HEX);
    assert!(
        bytes.windows(needle.len()).any(|w| w == needle),
        "expected the hex-text key fragment a26331"
    );
}

/// The committed 60-byte populated `BatchResponse` numeric body
/// (`G::BATCH_RESPONSE_NUMERIC`, transcribed verbatim).
const REACTIVE_SUCCESS_BODY_HEX: &str = "8700070181a17581019002900381a16f81a1750104050586000101a9636f6d6d69747465640529062a07c308000681a364623082000301919201a16e";
