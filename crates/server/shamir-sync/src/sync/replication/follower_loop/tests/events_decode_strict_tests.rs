//! STRICT-DECODERS (#2203): the follower pull-loop's peer `events` payload
//! decoder (`loop_body.rs`, step 7) must consume exactly one MessagePack
//! value spanning the whole payload. These tests mirror the production
//! call site exactly: the leader-side producer codec
//! (`rmp_serde::to_vec_named`, as the wire transport's `WireReplSource`
//! ships it inside `ReplResponse::Pull.events`) produces the control, and
//! the same bytes with hostile appended payload must be refused by
//! `decode_events_strict`, including its typed `ReplError::Decode`
//! conversion, instead of being silently ignored.

use bytes::Bytes;
use shamir_db::engine::tx::{ChangeOp, ChangelogEvent, RecordChange, ReplicatedEvent};
use shamir_types::access::Actor;

use crate::replication::error::ReplError;
use crate::replication::follower_loop::loop_body::decode_events_strict;

/// One producer-valid `ReplicatedEvent`, encoded with the same wire codec
/// the leader transport uses.
fn producer_valid_events_bytes() -> Vec<u8> {
    let event = ReplicatedEvent {
        event: ChangelogEvent {
            repo: "repo".to_owned(),
            commit_version: 7,
            tx_id: 3,
            actor: Actor::User(42),
            timestamp_ns: 1_000,
            changes: vec![RecordChange {
                table: "t".to_owned(),
                key: Bytes::from(vec![1, 2, 3]),
                op: ChangeOp::Put,
                value: Some(Bytes::from(vec![9])),
            }],
        },
        field_bindings: Vec::new(),
    };
    rmp_serde::to_vec_named(&[event]).expect("encode producer-valid events")
}

/// VALID CONTROL: the producer-valid events payload decodes successfully
/// and round-trips — strict framing changes nothing for well-formed
/// leader replies.
#[test]
fn events_decode_strict_accepts_producer_valid_payload() {
    let bytes = producer_valid_events_bytes();
    let decoded: Vec<ReplicatedEvent> =
        decode_events_strict(&bytes).expect("producer-valid payload must decode");
    assert_eq!(decoded.len(), 1);
    assert_eq!(decoded[0].event.repo, "repo");
    assert_eq!(decoded[0].event.commit_version, 7);
    assert_eq!(decoded[0].event.changes.len(), 1);
    assert_eq!(decoded[0].event.changes[0].table, "t");
}

/// HOSTILE: the same producer-valid payload with appended bytes must be
/// refused — `rmp_serde::from_slice` would stop after the first value and
/// silently ignore the appendage; the strict decoder does not.
#[test]
fn events_decode_strict_refuses_appended_bytes() {
    let mut hostile = producer_valid_events_bytes();
    hostile.extend_from_slice(&[0xC0]); // a trailing msgpack nil
    let decoded = decode_events_strict(&hostile[..hostile.len() - 1])
        .expect("the producer-valid prefix must decode");
    assert_eq!(decoded.len(), 1);

    assert!(matches!(
        decode_events_strict(&hostile),
        Err(ReplError::Decode(_))
    ));
}
