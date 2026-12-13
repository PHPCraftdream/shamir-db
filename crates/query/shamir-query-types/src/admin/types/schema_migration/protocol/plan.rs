use serde::{Deserialize, Serialize};

use super::{SchemaMigrationPredecessor, SchemaMigrationTarget};
use crate::admin::types::schema_migration::{
    SchemaMigrationBody, SchemaMigrationMetadata, SchemaMigrationSubmission,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SchemaMigrationWarning {
    ServerGlobalRegistrationBlastRadius,
    MaintenanceFenceRequired,
    RecoveryRequiresPostcondition,
    DependencyListMustBeReviewed,
    DataDmlNotAdmitted,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SchemaMigrationPlanRequest {
    pub protocol_version: u16,
    pub target: SchemaMigrationTarget,
    pub expected_predecessor: SchemaMigrationPredecessor,
    pub migrations: Vec<SchemaMigrationSubmission>,
}

impl SchemaMigrationPlanRequest {
    pub fn from_bodies(
        target: SchemaMigrationTarget,
        expected_predecessor: SchemaMigrationPredecessor,
        bodies: &[SchemaMigrationBody],
        checksums: &[[u8; 32]],
    ) -> Result<Self, crate::admin::types::SchemaMigrationError> {
        if bodies.len() != checksums.len() {
            return Err(crate::admin::types::SchemaMigrationError::UnsafeOperation(
                "each planned migration requires a matching checksum",
            ));
        }
        crate::admin::types::schema_migration::validate_migration_set(bodies)?;
        let migrations = bodies
            .iter()
            .zip(checksums)
            .map(|(body, checksum)| SchemaMigrationSubmission::new(body, *checksum))
            .collect();
        Ok(Self {
            protocol_version: 1,
            target,
            expected_predecessor,
            migrations,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SchemaMigrationPlannedOperation {
    pub operation_index: u32,
    pub operation_kind: String,
    pub target: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_bound: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dependent_functions: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub affected_database_registrations: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SchemaMigrationPlanResult {
    pub protocol_version: u16,
    pub migration: SchemaMigrationMetadata,
    #[serde(with = "crate::wire::scalars::checksum32")]
    pub checksum: [u8; 32],
    #[serde(with = "reply_predecessor")]
    pub predecessor: SchemaMigrationPredecessor,
    pub operations: Vec<SchemaMigrationPlannedOperation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_work_bound: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<SchemaMigrationWarning>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery_summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requires_server_wide_fence: Option<bool>,
}

/// Reply-slot predecessor codec. Named mode keeps the legacy hand-built
/// projection of the plan reply byte-for-byte: `migration_id` present only
/// when `Some`, the ordinal as an integer, and the checksum as msgpack BIN.
/// Wire mode keeps the ordinary derived form (numeric field map), and
/// deserialization delegates in both modes: rmp-serde forwards bin to the
/// fixed-array visitor, so both the bin reply form and the array request
/// form decode.
mod reply_predecessor {
    use serde::de::{Deserialize, Deserializer};
    use serde::ser::SerializeMap;
    use serde::Serialize;
    use shamir_types::types::value::QueryValue;

    use super::SchemaMigrationPredecessor;
    use crate::wire::codec::is_wire_mode;

    pub(super) fn serialize<S: serde::Serializer>(
        predecessor: &SchemaMigrationPredecessor,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        if is_wire_mode() {
            return predecessor.serialize(serializer);
        }
        let mut map = serializer.serialize_map(Some(match predecessor.migration_id {
            Some(_) => 3,
            None => 2,
        }))?;
        if let Some(id) = &predecessor.migration_id {
            map.serialize_entry("migration_id", id)?;
        }
        map.serialize_entry("ordinal", &QueryValue::Int(predecessor.ordinal as i64))?;
        map.serialize_entry("checksum", &QueryValue::Bin(predecessor.checksum.to_vec()))?;
        map.end()
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<SchemaMigrationPredecessor, D::Error> {
        SchemaMigrationPredecessor::deserialize(deserializer)
    }
}
