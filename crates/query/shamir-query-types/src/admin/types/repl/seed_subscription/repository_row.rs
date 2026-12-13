use serde::{Deserialize, Serialize};

/// Recorded or observed upstream identity: `{lineage_id: [u8;16],
/// history_epoch: u64}` on the named path, declaration indexes 0/1 on the
/// numeric path (wire contract: identity keys 0=lineage_id, 1=history_epoch).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeedLineageIdentity {
    pub lineage_id: [u8; 16],
    pub history_epoch: u64,
}

/// Installation progress of a seeded repository (wire contract: numeric
/// variant ids 0 ordinary, 1 installing, 2 complete; the named form stays
/// the lane-C snake_case strings).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SeedInstallationState {
    Ordinary,
    Installing,
    Complete,
}

/// Live repository status row: the enriched 23-field map the producer emits
/// for every stream with a locally resolved repository (`DB/execute/
/// replication_seed/status.rs`). All 23 named keys are always present;
/// absent facts are PRESENT NIL (`Option::None` serializes as `c0`), and
/// the declaration order below IS the named byte order of the lane-C
/// capture. Positions and epochs are u64-EXACT in both modes: the typed
/// named form writes an exact msgpack uint64 and the named decode replays
/// through a u64-exact raw buffer (`RawRow`), never through `QueryValue`
/// (whose `Big` leaf serializes as a decimal string). Only the legacy
/// QueryValue producer record lowers such a leaf, and the strict typed
/// decode refuses that shape.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeedRepositoryLiveStatus {
    pub db: String,
    pub repo: String,
    pub name: String,
    pub state: String,
    pub subscription_state: String,
    pub status_message: Option<String>,
    pub last_terminal_reason: Option<String>,
    pub recorded_identity: Option<SeedLineageIdentity>,
    pub observed_identity: Option<SeedLineageIdentity>,
    pub upstream_bookmark: Option<u64>,
    pub next_pull_version: Option<u64>,
    pub local_consistent_version: Option<u64>,
    pub certified_gap_first: Option<u64>,
    pub certified_gap_through: Option<u64>,
    pub artifact_digest: Option<String>,
    pub source_db: Option<String>,
    pub source_repo: Option<String>,
    pub source_lineage_id: Option<[u8; 16]>,
    pub source_history_epoch: Option<u64>,
    pub seed_source_version: Option<u64>,
    pub local_baseline_version: Option<u64>,
    pub schema_digest: Option<String>,
    pub installation_state: SeedInstallationState,
}
