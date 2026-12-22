//! Facade shim: the tx layer is the crate `shamir-engine-tx`; every historical
//! `tx::*` path keeps resolving here with the audience it had.

pub use shamir_engine_tx::{apply_replicated, commit, recovery, replicated_event};
pub use shamir_engine_tx::{
    apply_replicated_batch, commit_phases, commit_tx, drainer, predicate_range,
    recover_inflight_v2, release_interactive_tx_locks, replay_v2_entry, replay_v2_op, tx_outcome,
    wal_ops_from_tx, ApplyOutcome, ApplyPolicy, BackgroundCommitHandle, ChangeOp, ChangelogEvent,
    CommitError, IsolationLevel, JournalRead, MaterializationState, RecordChange, ReplicatedEvent,
    RepoCore, RepoVersionProvider, SnapshotGuard, TxContext, TxId, TxOutcome,
};

pub(crate) use shamir_engine_tx::{ack, clean_horizon, cold_reconcile, drain, pre_commit};
pub(crate) use shamir_engine_tx::{release_pessimistic_locks, CommitTailBarrier, TxHorizon};

// Internals reached by the facade's own suites (`tests` below).
#[cfg(test)]
pub(crate) use shamir_engine_tx::{materialize, publish_journaled, replication, test_seams};

// The tx suites that need `RepoInstance` live beside the crate they cover.
#[cfg(test)]
#[path = "../../../shamir-engine-tx/src/tests/mod.rs"]
pub(crate) mod tests;
