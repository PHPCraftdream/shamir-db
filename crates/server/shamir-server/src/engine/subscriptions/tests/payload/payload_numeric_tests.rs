//! Numeric-wire byte oracles for the Records/Keys/snapshot payload builders
//! and the reactive failure encoder. Each oracle fails if the numeric inner
//! profile emits anything but the frozen tagged `SubscriptionData` bytes
//! (report 451 §1/§2 vectors), if a present-nil user value is silently
//! dropped to an absent member, or if the raw storage-key fallback changes.

use shamir_db::types::value::QueryValue;
use shamir_query_types::subscription_wire::{
    decode_subscription_data, SubscriptionData, SubscriptionDataOp,
};
use shamir_query_types::wire::preflight::BodyCodec;
use shamir_tx::ChangeOp;

use crate::subscriptions::payload::{
    make_event_data, make_keys_data, make_reactive_error_data, make_snapshot_data,
    make_snapshot_keys_data,
};

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub(crate) fn op_str(op: SubscriptionDataOp) -> String {
    match op {
        SubscriptionDataOp::Put => "put".to_owned(),
        SubscriptionDataOp::Delete => "delete".to_owned(),
    }
}

fn put_change() -> shamir_tx::changefeed::RecordChange {
    let key = rmp_serde::encode::to_vec("k").unwrap();
    shamir_tx::changefeed::RecordChange {
        table: "users".into(),
        key: bytes::Bytes::from(key),
        op: ChangeOp::Put,
        value: None,
    }
}

fn assert_records_shape(bytes: &[u8]) -> SubscriptionData {
    match decode_subscription_data(bytes).unwrap() {
        data @ SubscriptionData::Records(_) => data,
        other => panic!("numeric live payload must be the Records variant: {other:?}"),
    }
}

#[test]
fn live_records_numeric_bytes_match_frozen_vector() {
    let change = put_change();
    let value = QueryValue::Int(42);
    let built = make_event_data(&change, Some(&value), 7, BodyCodec::Numeric)
        .expect("numeric records encode");
    assert_eq!(hex(&built), "81008500a57573657273010002a16b032a0407");
    match assert_records_shape(&built) {
        SubscriptionData::Records(record) => {
            assert_eq!(record.table, "users");
            assert_eq!(record.op, SubscriptionDataOp::Put);
            assert_eq!(record.key, QueryValue::Str("k".into()));
            assert_eq!(record.value, Some(QueryValue::Int(42)));
            assert_eq!(record.commit_version, 7);
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn omitted_value_is_absent_member_not_nil() {
    let change = put_change();
    let built =
        make_event_data(&change, None, 3, BodyCodec::Numeric).expect("numeric records encode");
    assert_eq!(hex(&built), "81008400a57573657273010002a16b0403");
    match assert_records_shape(&built) {
        SubscriptionData::Records(record) => {
            assert!(record.value.is_none(), "absent value must stay absent");
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn present_nil_value_survives_as_present_nil_member() {
    let change = put_change();
    let built = make_event_data(&change, Some(&QueryValue::Null), 7, BodyCodec::Numeric)
        .expect("numeric records encode");
    assert_eq!(hex(&built), "81008500a57573657273010002a16b03c00407");
    match assert_records_shape(&built) {
        SubscriptionData::Records(record) => {
            assert_eq!(record.value, Some(QueryValue::Null));
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn keys_delete_numeric_bytes_match_frozen_vector() {
    let key = rmp_serde::encode::to_vec("k").unwrap();
    let built = make_keys_data("users", &ChangeOp::Delete, &key, 9, BodyCodec::Numeric)
        .expect("numeric keys encode");
    assert_eq!(hex(&built), "81018400a57573657273010102a16b0309");
    match decode_subscription_data(&built).unwrap() {
        SubscriptionData::Keys(record) => {
            assert_eq!(record.op, SubscriptionDataOp::Delete);
            assert_eq!(record.commit_version, 9);
        }
        other => panic!("numeric keys payload must be the Keys variant: {other:?}"),
    }
}

#[test]
fn unparseable_key_falls_back_to_raw_hex_text() {
    // 0xc1 is the one MessagePack marker that is never used, so it cannot
    // parse: the stable hex-of-all-raw-bytes form must ride as a string.
    let key = [0xc1];
    let built = make_keys_data("users", &ChangeOp::Put, &key, 1, BodyCodec::Numeric)
        .expect("numeric keys encode");
    assert_eq!(hex(&built), "81018400a57573657273010002a263310301");
    match decode_subscription_data(&built).unwrap() {
        SubscriptionData::Keys(record) => {
            assert_eq!(record.key, QueryValue::Str("c1".into()));
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn snapshot_records_numeric_bytes_match_frozen_vector() {
    let key = QueryValue::Str("k".into());
    let mut row = shamir_db::types::common::new_map();
    row.insert("_id".to_owned(), QueryValue::Str("k".into()));
    let value = QueryValue::Map(row);
    let built = make_snapshot_data("users", &key, &value, BodyCodec::Numeric)
        .expect("numeric snapshot encode");
    assert_eq!(
        hex(&built),
        "81008500a57573657273010002a16b0381a35f6964a16b0400"
    );
    match assert_records_shape(&built) {
        SubscriptionData::Records(record) => {
            assert_eq!(record.commit_version, 0, "snapshot wire version is zero");
            assert_eq!(record.value, Some(value));
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn snapshot_keys_numeric_bytes_match_frozen_vector() {
    let key = QueryValue::Str("k".into());
    let built = make_snapshot_keys_data("users", &key, BodyCodec::Numeric)
        .expect("numeric snapshot keys encode");
    assert_eq!(hex(&built), "81018400a57573657273010002a16b0300");
    match decode_subscription_data(&built).unwrap() {
        SubscriptionData::Keys(record) => {
            assert_eq!(record.commit_version, 0);
        }
        other => panic!("numeric snapshot keys payload must be the Keys variant: {other:?}"),
    }
}

#[test]
fn reactive_failure_numeric_is_tagged_and_named_stays_the_error_map() {
    let numeric = make_reactive_error_data("x", BodyCodec::Numeric).expect("numeric failure");
    assert_eq!(hex(&numeric), "81038100a178");
    match decode_subscription_data(&numeric).unwrap() {
        SubscriptionData::ReactiveError(error) => assert_eq!(error.error, "x"),
        other => panic!("numeric failure must be the ReactiveError variant: {other:?}"),
    }
    let named = make_reactive_error_data("x", BodyCodec::Named).expect("named failure");
    assert_eq!(hex(&named), "81a56572726f72a178");
}
