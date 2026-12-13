use serde::{Deserialize, Serialize};
use shamir_db::types::value::QueryValue;
use shamir_query_types::subscription_wire::{
    encode_subscription_data, ReactiveError, SubscriptionData, SubscriptionDataOp,
    SubscriptionKeyRecord, SubscriptionRecord, SubscriptionWireError,
};
use shamir_query_types::wire::preflight::{encode_reply, BodyCodec};
use shamir_tx::ChangeOp;

pub fn hex_encode(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        write!(s, "{b:02x}").expect("write to String is infallible");
    }
    s
}

fn key_value_from_storage_bytes(bytes: &[u8]) -> QueryValue {
    // Master-parity decode: a key whose bytes are exactly ONE MessagePack
    // value keeps its decoded form (string table keys stay strings — the
    // named payload parity oracle pins this). Anything else falls back to
    // the stable hex form of the raw bytes: raw binary record ids must not
    // truncate to their first byte's value the way an unguarded
    // `from_slice` would (it ignores trailing bytes).
    let mut deserializer = rmp_serde::Deserializer::new(std::io::Cursor::new(bytes));
    if let Ok(value) = QueryValue::deserialize(&mut deserializer) {
        if deserializer.position() == bytes.len() as u64 {
            return value;
        }
    }
    QueryValue::Str(hex_encode(bytes))
}

fn data_op(op: &ChangeOp) -> SubscriptionDataOp {
    match op {
        ChangeOp::Put => SubscriptionDataOp::Put,
        ChangeOp::Delete => SubscriptionDataOp::Delete,
    }
}

fn named_encode<T: Serialize>(
    payload: &T,
    codec: BodyCodec,
) -> Result<Vec<u8>, SubscriptionWireError> {
    encode_reply(payload, codec).map_err(|error| SubscriptionWireError::Encode(error.to_string()))
}

fn named_str(op: &ChangeOp) -> &'static str {
    match op {
        ChangeOp::Put => "put",
        ChangeOp::Delete => "delete",
    }
}

#[derive(Serialize)]
struct EventData<'a> {
    table: &'a str,
    op: &'a str,
    key: &'a QueryValue,
    #[serde(skip_serializing_if = "Option::is_none")]
    value: Option<&'a QueryValue>,
    commit_version: u64,
}

/// Encode one live/replayed record change. Under the numeric inner profile
/// the payload is the tagged `SubscriptionData::Records` root; the named
/// format is byte-identical to the historical `EventData` map. An encode
/// failure is returned as `Err` — never silently as empty success bytes.
pub fn make_event_data(
    change: &shamir_tx::changefeed::RecordChange,
    value_qv: Option<&QueryValue>,
    commit_version: u64,
    codec: BodyCodec,
) -> Result<Vec<u8>, SubscriptionWireError> {
    let key_value = key_value_from_storage_bytes(&change.key);
    if matches!(codec, BodyCodec::Numeric) {
        // `QueryValue` IS `shamir_types::Value<String>`: the wire record's
        // literal key/value borrow the decoded forms directly. Absent vs
        // present-nil value follows `value_qv` exactly (a present nil user
        // value must survive as member id 3 = nil, not as an omitted id).
        let record = SubscriptionRecord {
            table: change.table.clone(),
            op: data_op(&change.op),
            key: key_value,
            value: value_qv.cloned(),
            commit_version,
        };
        encode_subscription_data(&SubscriptionData::Records(record))
    } else {
        let payload = EventData {
            table: &change.table,
            op: named_str(&change.op),
            key: &key_value,
            value: value_qv,
            commit_version,
        };
        named_encode(&payload, codec)
    }
}

#[derive(Serialize)]
struct KeysData<'a> {
    table: &'a str,
    op: &'a str,
    key: &'a QueryValue,
    commit_version: u64,
}

/// Encode one live/replayed key-only change (`SubscriptionData::Keys` under
/// the numeric inner profile; the historical `KeysData` map named).
pub fn make_keys_data(
    table: &str,
    op: &ChangeOp,
    key: &[u8],
    commit_version: u64,
    codec: BodyCodec,
) -> Result<Vec<u8>, SubscriptionWireError> {
    let key_value = key_value_from_storage_bytes(key);
    if matches!(codec, BodyCodec::Numeric) {
        let record = SubscriptionKeyRecord {
            table: table.to_owned(),
            op: data_op(op),
            key: key_value,
            commit_version,
        };
        encode_subscription_data(&SubscriptionData::Keys(record))
    } else {
        let payload = KeysData {
            table,
            op: named_str(op),
            key: &key_value,
            commit_version,
        };
        named_encode(&payload, codec)
    }
}

#[derive(Serialize)]
struct SnapshotEvent<'a> {
    table: &'a str,
    op: &'a str,
    key: &'a QueryValue,
    value: &'a QueryValue,
    commit_version: u64,
}

/// Snapshot Records payload: `op = put`, wire `commit_version` 0, the row's
/// `_id` (or nil) as the key and the full record as a PRESENT value member.
pub fn make_snapshot_data(
    table: &str,
    key: &QueryValue,
    value: &QueryValue,
    codec: BodyCodec,
) -> Result<Vec<u8>, SubscriptionWireError> {
    if matches!(codec, BodyCodec::Numeric) {
        let record = SubscriptionRecord {
            table: table.to_owned(),
            op: SubscriptionDataOp::Put,
            key: key.clone(),
            value: Some(value.clone()),
            commit_version: 0,
        };
        encode_subscription_data(&SubscriptionData::Records(record))
    } else {
        let payload = SnapshotEvent {
            table,
            op: "put",
            key,
            value,
            commit_version: 0,
        };
        named_encode(&payload, codec)
    }
}

#[derive(Serialize)]
struct SnapshotKeys<'a> {
    table: &'a str,
    op: &'a str,
    key: &'a QueryValue,
    commit_version: u64,
}

/// Snapshot Keys payload: the same declared field order as the live Keys
/// payload (`table, op, key, commit_version` — no value member) so a
/// numeric subscriber decodes snapshot frames identically.
pub fn make_snapshot_keys_data(
    table: &str,
    key: &QueryValue,
    codec: BodyCodec,
) -> Result<Vec<u8>, SubscriptionWireError> {
    if matches!(codec, BodyCodec::Numeric) {
        let record = SubscriptionKeyRecord {
            table: table.to_owned(),
            op: SubscriptionDataOp::Put,
            key: key.clone(),
            commit_version: 0,
        };
        encode_subscription_data(&SubscriptionData::Keys(record))
    } else {
        let payload = SnapshotKeys {
            table,
            op: "put",
            key,
            commit_version: 0,
        };
        named_encode(&payload, codec)
    }
}

/// Reactive Batch/Call failure payload: `{error: …}` named, the tagged
/// `SubscriptionData::ReactiveError` root numeric.
pub fn make_reactive_error_data(
    error: &str,
    codec: BodyCodec,
) -> Result<Vec<u8>, SubscriptionWireError> {
    if matches!(codec, BodyCodec::Numeric) {
        encode_subscription_data(&SubscriptionData::ReactiveError(ReactiveError {
            error: error.to_owned(),
        }))
    } else {
        let mut m = shamir_collections::TMap::default();
        m.insert("error".to_owned(), QueryValue::Str(error.to_owned()));
        named_encode(&QueryValue::Map(m), codec)
    }
}
