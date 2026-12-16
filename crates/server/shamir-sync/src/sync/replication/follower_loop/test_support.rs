use shamir_db::engine::tx::ReplicatedEvent;
use shamir_query_types::wire::replicated::{
    ReplicatedChangeOp as WireChangeOp, ReplicatedEvent as WireReplicatedEvent,
    ReplicatedRecordChange as WireChange,
};

pub(crate) fn wire_events(events: &[ReplicatedEvent]) -> Vec<WireReplicatedEvent> {
    events
        .iter()
        .map(|event| WireReplicatedEvent {
            repo: event.event.repo.clone(),
            commit_version: event.event.commit_version,
            tx_id: event.event.tx_id,
            actor: event.event.actor.clone(),
            timestamp_ns: event.event.timestamp_ns,
            changes: event
                .event
                .changes
                .iter()
                .map(|change| WireChange {
                    table: change.table.clone(),
                    key: change.key.to_vec(),
                    op: match change.op {
                        shamir_db::engine::tx::ChangeOp::Put => WireChangeOp::Put,
                        shamir_db::engine::tx::ChangeOp::Delete => WireChangeOp::Delete,
                    },
                    value: change.value.as_ref().map(|value| value.to_vec()),
                })
                .collect(),
            field_bindings: event.field_bindings.clone(),
        })
        .collect()
}

pub(crate) fn pull_body_events(bytes: &[u8]) -> Vec<ReplicatedEvent> {
    crate::replication::follower_loop::loop_body::decode_events_strict(bytes)
        .expect("producer numeric events decode")
}
