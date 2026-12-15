use crate::wire::codec::{wire_decode, wire_encode};
use crate::wire::replicated::{ReplicatedChangeOp, ReplicatedEvent, ReplicatedRecordChange};
use shamir_types::access::Actor;

fn sample(actor: Actor, op: ReplicatedChangeOp) -> ReplicatedEvent {
    ReplicatedEvent {
        repo: "main".into(),
        commit_version: 9,
        tx_id: 12,
        actor,
        timestamp_ns: 77,
        changes: vec![ReplicatedRecordChange {
            table: "users".into(),
            key: vec![1, 2, 3],
            op,
            value: Some(vec![4, 5]),
        }],
        field_bindings: vec![
            (11, "first".into()),
            (12, "second".into()),
            (13, "third".into()),
        ],
    }
}

#[test]
fn replicated_event_numeric_variants_round_trip_and_named_maps_are_refused() {
    for event in [
        sample(Actor::System, ReplicatedChangeOp::Put),
        sample(Actor::Admin(42), ReplicatedChangeOp::Delete),
        sample(Actor::User(73), ReplicatedChangeOp::Put),
    ] {
        let numeric = wire_encode(&event).unwrap();
        assert_eq!(numeric[0], 0x91);
        assert_eq!(numeric[1], 0x87);
        assert!(numeric.windows(2).any(|window| window == [0xC4, 0x03]));
        assert_eq!(wire_decode::<ReplicatedEvent>(&numeric).unwrap(), event);
        let named = rmp_serde::to_vec_named(&event).unwrap();
        assert!(wire_decode::<ReplicatedEvent>(&named).is_err());
    }
}
