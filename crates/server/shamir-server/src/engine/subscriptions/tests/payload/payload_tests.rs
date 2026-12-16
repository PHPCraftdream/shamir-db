//! Named-wire byte parity for the Records/Keys payload builders: the bytes
//! produced by `make_event_data` / `make_keys_data` must be identical to
//! `rmp_serde::to_vec_named` over the same typed value, preserving the
//! `EventData`/`KeysData` field order and `Option` omission behavior.

use bytes::Bytes;
use serde::Serialize;
use shamir_db::types::value::QueryValue;
use shamir_query_types::wire::preflight::BodyCodec;
use shamir_tx::ChangeOp;

use crate::subscriptions::payload::{make_event_data, make_keys_data};

#[derive(Serialize)]
struct ExpectedEventData<'a> {
    table: &'a str,
    op: &'a str,
    key: &'a QueryValue,
    #[serde(skip_serializing_if = "Option::is_none")]
    value: Option<&'a QueryValue>,
    commit_version: u64,
}

#[derive(Serialize)]
struct ExpectedKeysData<'a> {
    table: &'a str,
    op: &'a str,
    key: &'a QueryValue,
    commit_version: u64,
}

fn put_change() -> shamir_tx::changefeed::RecordChange {
    let key = rmp_serde::encode::to_vec("k").unwrap();
    shamir_tx::changefeed::RecordChange {
        table: "users".into(),
        key: Bytes::from(key),
        op: ChangeOp::Put,
        value: None,
    }
}

#[test]
fn event_data_named_bytes_match_to_vec_named_with_value() {
    let change = put_change();
    let value = QueryValue::Int(42);
    let built = make_event_data(&change, Some(&value), None, 7, 0, BodyCodec::Named)
        .expect("named records encode");
    let key = rmp_serde::from_slice::<QueryValue>(&change.key).unwrap();
    let expected = ExpectedEventData {
        table: "users",
        op: "put",
        key: &key,
        value: Some(&value),
        commit_version: 7,
    };
    assert_eq!(built, rmp_serde::to_vec_named(&expected).unwrap());
}

#[test]
fn event_data_named_bytes_match_to_vec_named_without_value() {
    let change = put_change();
    let built =
        make_event_data(&change, None, None, 3, 0, BodyCodec::Named).expect("named records encode");
    let key = rmp_serde::from_slice::<QueryValue>(&change.key).unwrap();
    let expected = ExpectedEventData {
        table: "users",
        op: "put",
        key: &key,
        value: None,
        commit_version: 3,
    };
    assert_eq!(built, rmp_serde::to_vec_named(&expected).unwrap());
}

#[test]
fn keys_data_named_bytes_match_to_vec_named() {
    let key = rmp_serde::encode::to_vec("k").unwrap();
    let built = make_keys_data("users", &ChangeOp::Delete, &key, 9, 0, BodyCodec::Named)
        .expect("named keys encode");
    let key_value = rmp_serde::from_slice::<QueryValue>(&key).unwrap();
    let expected = ExpectedKeysData {
        table: "users",
        op: "delete",
        key: &key_value,
        commit_version: 9,
    };
    assert_eq!(built, rmp_serde::to_vec_named(&expected).unwrap());
}

#[test]
fn keys_data_named_bytes_match_to_vec_named_for_unparseable_key() {
    // 0xc1 is the one MessagePack marker that is never used, so it cannot parse.
    let key = [0xc1];
    let built = make_keys_data("users", &ChangeOp::Put, &key, 1, 0, BodyCodec::Named)
        .expect("named keys encode");
    let expected = ExpectedKeysData {
        table: "users",
        op: "put",
        key: &QueryValue::Str("c1".into()),
        commit_version: 1,
    };
    assert_eq!(built, rmp_serde::to_vec_named(&expected).unwrap());
}
