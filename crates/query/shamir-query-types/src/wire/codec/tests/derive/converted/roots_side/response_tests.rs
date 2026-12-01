//! Root-oracle for [`DbResponse`] (task #221 step 6.3 part (b), root-oracle
//! shard): exhaustive 28-variant coverage of the numeric wire grammar.
//!
//! Per sample (declaration-order variant id from `db_message.rs`):
//! 1. named bytes via `rmp_serde::to_vec_named` (the pre-existing named form),
//! 2. numeric bytes via `wire_encode` (WireCodec + IndexedKeys),
//! 3. numeric variant prefix/id assertion: unit variants encode the BARE id
//!    (`lib.rs` unit arm); payload variants encode the one-entry map
//!    `{id: payload}` — id 0x81 fixmap header followed by the zero-based
//!    declaration index,
//! 4. `wire_decode` roundtrip with exhaustive variant identification
//!    (no `PartialEq` on `DbResponse`),
//! 5. named byte equality after re-encoding the decoded value named,
//! 6. strict `wire_decode` REFUSES the named bytes (string identifier
//!    rejection),
//! 7. normal `rmp_serde::from_slice` REFUSES the numeric bytes (integer tag
//!    key never matches the string `kind` tag),
//! 8. the four unit variants (`Pong` id 0, `ApiTokenRevoked` id 9,
//!    `ShapeStatsReset` id 13, `ChangePasswordOk` id 21) additionally decode
//!    from the `{id: nil}` map form.
//!
//! All per-sample failures are collected into one final diagnostic; each
//! failure names the variant and the failing oracle. Typed-error matrix
//! semantics are shared with `typed_error_contract` and exercised in its own
//! file; only `InvalidIdentifier` matching is reused here.

use crate::admin::{ActivityPage, CancelOutcome, ShapeStatsPage, ShapeStatsTotals};
use crate::auth::SecretString;
use crate::batch::{BatchResponse, TransactionInfo, VisibilityState};
use crate::read::{DdlOpKind, DdlOpState, DdlOpStatus, QueryRecord, QueryResult};
use crate::wire::codec::tests::derive::typed_error_contract::{self, Expected};
use crate::wire::codec::{is_wire_mode, wire_decode, wire_encode};
use crate::wire::{
    error_code, ApiTokenChannels, ApiTokenMode, ApiTokenView, CreatedApiToken, CursorId,
    DbResponse, OperatorStatus, ReplResponse, StatusReplication, StatusRepository, StatusRole,
    StatusStampOutcome, StatusWal,
};
use shamir_collections::TMap;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::QueryValue;

// ---------------------------------------------------------------------------
// Sample-value builders
// ---------------------------------------------------------------------------

fn batch_response() -> BatchResponse {
    BatchResponse {
        id: QueryValue::Null,
        results: TMap::default(),
        execution_plan: vec![],
        edge_provenance: TMap::default(),
        execution_time_us: 5,
        transaction: None,
        interner_delta: TMap::default(),
    }
}

fn api_token_view() -> ApiTokenView {
    ApiTokenView {
        id: "dG9r".into(),
        label: "ci".into(),
        owner: "bob".into(),
        mode: ApiTokenMode::ReadOnly,
        channels: ApiTokenChannels::Rest,
        databases: Some(vec!["db0".into()]),
        created_at_ns: 1,
        expires_at_ns: 2,
        revoked_at_ns: Some(3),
    }
}

fn operator_status() -> OperatorStatus {
    OperatorStatus {
        server_version: "0.0.0-test".into(),
        format_epoch: 1,
        stamp_outcome: StatusStampOutcome::Unchanged,
        uptime_ms: 42,
        role: StatusRole::Follower,
        node_id: Some("node-a".into()),
        replication: vec![StatusReplication {
            db: "db0".into(),
            repo: "main".into(),
            gap_versions_merged: 0,
            age: None,
            receipt_age_ns: Some(7),
        }],
        repositories: vec![StatusRepository {
            db: "db0".into(),
            repo: "main".into(),
            effective: crate::durability::DurabilityOverride::default(),
            stored: None,
            wal: StatusWal {
                backend_mem: false,
                watermark_w: 10,
                recoverable_through: 9,
                pending_versions: 1,
                first_pending_version: Some(10),
                first_pending_age_ns: Some(3),
                sync_now_calls: 2,
                sync_rounds: 2,
                sync_coalesced: 0,
                sync_errors: 0,
                sync_duration_ns: 100,
            },
        }],
    }
}

fn nonce_bytes(n: u8) -> Vec<u8> {
    vec![n; 16]
}

// ---------------------------------------------------------------------------
// Exhaustive variant identification — a NEW DbResponse VARIANT BREAKS
// COMPILATION here (no wildcard arm).
// ---------------------------------------------------------------------------

fn variant_name(response: &DbResponse) -> &'static str {
    match response {
        DbResponse::Pong => "Pong",
        DbResponse::VisibilityObserved { .. } => "VisibilityObserved",
        DbResponse::AsOfVisibilityTimeout { .. } => "AsOfVisibilityTimeout",
        DbResponse::Batch { .. } => "Batch",
        DbResponse::UserCreated { .. } => "UserCreated",
        DbResponse::SuperuserSet { .. } => "SuperuserSet",
        DbResponse::ReplicatorSet { .. } => "ReplicatorSet",
        DbResponse::ApiTokenCreated(_) => "ApiTokenCreated",
        DbResponse::ApiTokensListed { .. } => "ApiTokensListed",
        DbResponse::ApiTokenRevoked => "ApiTokenRevoked",
        DbResponse::ApiUserTokensRevoked { .. } => "ApiUserTokensRevoked",
        DbResponse::ActivityPage { .. } => "ActivityPage",
        DbResponse::ShapeStatsPage { .. } => "ShapeStatsPage",
        DbResponse::ShapeStatsReset => "ShapeStatsReset",
        DbResponse::Error { .. } => "Error",
        DbResponse::TxOpened { .. } => "TxOpened",
        DbResponse::TxBatch { .. } => "TxBatch",
        DbResponse::TxCommitted { .. } => "TxCommitted",
        DbResponse::TxRolledBack { .. } => "TxRolledBack",
        DbResponse::Repl(_) => "Repl",
        DbResponse::ChangePasswordChallenge { .. } => "ChangePasswordChallenge",
        DbResponse::ChangePasswordOk => "ChangePasswordOk",
        DbResponse::CursorPage { .. } => "CursorPage",
        DbResponse::CursorClosed { .. } => "CursorClosed",
        DbResponse::DdlOpStatus { .. } => "DdlOpStatus",
        DbResponse::CancelOutcome { .. } => "CancelOutcome",
        DbResponse::Status { .. } => "Status",
        DbResponse::Record { .. } => "Record",
    }
}

/// `(variant name, declaration-order id, value)` sample table — one entry per
/// `DbResponse` variant, ids are the zero-based declaration indices in
/// `db_message.rs`.
fn samples() -> Vec<(&'static str, u8, DbResponse)> {
    vec![
        ("Pong", 0, DbResponse::Pong),
        (
            "VisibilityObserved",
            1,
            DbResponse::VisibilityObserved {
                version: 42,
                visibility: VisibilityState::Visible,
            },
        ),
        (
            "AsOfVisibilityTimeout",
            2,
            DbResponse::AsOfVisibilityTimeout {
                code: "lock_timeout".into(),
                message: "read-wait timed out".into(),
                requested: 42,
                visible_through: 41,
                blocking_version: 42,
            },
        ),
        (
            "Batch",
            3,
            DbResponse::Batch {
                response: batch_response(),
            },
        ),
        (
            "UserCreated",
            4,
            DbResponse::UserCreated {
                name: "alice".into(),
                user_id: nonce_bytes(1),
            },
        ),
        (
            "SuperuserSet",
            5,
            DbResponse::SuperuserSet {
                user: "bob".into(),
                on: true,
            },
        ),
        (
            "ReplicatorSet",
            6,
            DbResponse::ReplicatorSet {
                user: "carol".into(),
                on: false,
            },
        ),
        (
            "ApiTokenCreated",
            7,
            DbResponse::ApiTokenCreated(CreatedApiToken {
                id: "dG9r".into(),
                token: SecretString::new("s3cret".into()),
                label: "ci".into(),
                owner: "bob".into(),
                mode: ApiTokenMode::ReadOnly,
                channels: ApiTokenChannels::Rest,
                databases: Some(vec!["db0".into()]),
                created_at_ns: 1,
                expires_at_ns: 2,
            }),
        ),
        (
            "ApiTokensListed",
            8,
            DbResponse::ApiTokensListed {
                tokens: vec![api_token_view()],
            },
        ),
        ("ApiTokenRevoked", 9, DbResponse::ApiTokenRevoked),
        (
            "ApiUserTokensRevoked",
            10,
            DbResponse::ApiUserTokensRevoked { count: 2 },
        ),
        (
            "ActivityPage",
            11,
            DbResponse::ActivityPage {
                page: ActivityPage::new(Vec::new(), None),
            },
        ),
        (
            "ShapeStatsPage",
            12,
            DbResponse::ShapeStatsPage {
                page: ShapeStatsPage {
                    rows: Vec::new(),
                    other: ShapeStatsTotals {
                        executions: 0,
                        total_nanos: 0,
                        errors: 0,
                    },
                    tracked: 0,
                    truncated: false,
                },
            },
        ),
        ("ShapeStatsReset", 13, DbResponse::ShapeStatsReset),
        (
            "Error",
            14,
            DbResponse::Error {
                code: error_code::CANCELLED.into(),
                message: "cancelled".into(),
            },
        ),
        (
            "TxOpened",
            15,
            DbResponse::TxOpened {
                tx_handle: 9,
                snapshot_version: 41,
                isolation: "snapshot".into(),
            },
        ),
        (
            "TxBatch",
            16,
            DbResponse::TxBatch {
                response: batch_response(),
            },
        ),
        (
            "TxCommitted",
            17,
            DbResponse::TxCommitted {
                transaction: TransactionInfo::committed(1, 41, 42, true),
            },
        ),
        (
            "TxRolledBack",
            18,
            DbResponse::TxRolledBack { tx_handle: 9 },
        ),
        (
            "Repl",
            19,
            DbResponse::Repl(ReplResponse::Hello {
                leader_epoch: 7,
                repos: Vec::new(),
            }),
        ),
        (
            "ChangePasswordChallenge",
            20,
            DbResponse::ChangePasswordChallenge {
                server_nonce_cp: nonce_bytes(1),
                salt: nonce_bytes(2),
                kdf_memory_kb: 65536,
                kdf_time: 3,
                kdf_parallelism: 1,
                kdf_argon2_version: 0x13,
            },
        ),
        ("ChangePasswordOk", 21, DbResponse::ChangePasswordOk),
        (
            "CursorPage",
            22,
            DbResponse::CursorPage {
                cursor_id: CursorId(5),
                page: QueryResult::default(),
                has_more: false,
            },
        ),
        (
            "CursorClosed",
            23,
            DbResponse::CursorClosed {
                cursor_id: CursorId(5),
            },
        ),
        (
            "DdlOpStatus",
            24,
            DbResponse::DdlOpStatus {
                status: Some(DdlOpStatus {
                    op_id: RecordId([7u8; 16]),
                    kind: DdlOpKind::DropHashIndex {
                        index_name: "ix".into(),
                    },
                    state: DdlOpState::InProgress,
                }),
            },
        ),
        (
            "CancelOutcome",
            25,
            DbResponse::CancelOutcome {
                outcome: CancelOutcome::Cancelled,
            },
        ),
        (
            "Status",
            26,
            DbResponse::Status {
                status: operator_status(),
            },
        ),
        (
            "Record",
            27,
            DbResponse::Record {
                record: QueryRecord::Direct(QueryValue::Null),
            },
        ),
    ]
}

// ---------------------------------------------------------------------------
// Ratcheted BLOCKED list
// ---------------------------------------------------------------------------

/// Payload types that cannot be traversed NUMERICALLY on this base. Every
/// nested payload type reachable from the samples above carries a working
/// `Serialize`/`Deserialize` impl, so the serde-adapter wire codec traverses
/// all of them; no pending step-7 DTO blocks a sample, and the list is
/// empty. The length assertion is the ratchet — adding an entry requires an
/// owner decision, and any step-7 payload type reached from a sample must
/// land here with its exact variant/type path.
const BLOCKED: &[&str] = &[];

// ---------------------------------------------------------------------------
// Oracle
// ---------------------------------------------------------------------------

#[test]
fn db_response_numeric_oracle_exhaustive_all_28_variants() {
    assert_eq!(
        BLOCKED.len(),
        0,
        "ratcheted BLOCKED payload types must be empty: {BLOCKED:?}"
    );

    let table = samples();
    assert_eq!(table.len(), 28, "DbResponse must keep 28 variants");

    let mut failures: Vec<String> = Vec::new();

    for (name, id, value) in table {
        let is_unit = matches!(
            name,
            "Pong" | "ApiTokenRevoked" | "ShapeStatsReset" | "ChangePasswordOk"
        );

        // Sample integrity: the value really is the named variant.
        if variant_name(&value) != name {
            failures.push(format!("[{name}] sample/variant mismatch"));
            continue;
        }

        // 1. Named bytes (pre-existing internally-tagged form).
        let named = match rmp_serde::to_vec_named(&value) {
            Ok(bytes) => bytes,
            Err(error) => {
                failures.push(format!("[{name}/named-encode] rmp_serde error: {error}"));
                continue;
            }
        };

        // 2. Numeric bytes (WireCodec + IndexedKeys).
        let numeric = match wire_encode(&value) {
            Ok(bytes) => bytes,
            Err(error) => {
                failures.push(format!(
                    "[{name}/numeric-encode] wire_encode error: {error}"
                ));
                continue;
            }
        };

        // 3. Numeric variant prefix/id: unit -> bare id; payload -> {id: ..}
        //    as a one-entry fixmap (every id here is < 16, so the header is
        //    0x81 and the id is a single-byte positive fixint).
        if is_unit {
            if numeric != [id] {
                failures.push(format!(
                    "[{name}/numeric-prefix] expected bare id {id:#04x}, got {:02x?}",
                    numeric
                ));
            }
        } else if numeric.len() < 2 || numeric[0] != 0x81 || numeric[1] != id {
            failures.push(format!(
                "[{name}/numeric-prefix] expected {{id {id}}} one-entry map \
                 (0x81 {id:#04x} prefix), got {:02x?} prefix",
                &numeric[..numeric.len().min(2)]
            ));
        }

        // 4+5. Strict decode roundtrip, then named byte equality.
        match wire_decode::<DbResponse>(&numeric) {
            Ok(decoded) => {
                if variant_name(&decoded) != name {
                    failures.push(format!(
                        "[{name}/roundtrip-variant] decoded as {} instead",
                        variant_name(&decoded)
                    ));
                } else {
                    match rmp_serde::to_vec_named(&decoded) {
                        Ok(re_encoded) if re_encoded == named => {}
                        Ok(re_encoded) => failures.push(format!(
                            "[{name}/named-equality] re-encoded named bytes {:02x?} \
                             differ from original {:02x?}",
                            re_encoded, named
                        )),
                        Err(error) => {
                            failures
                                .push(format!("[{name}/named-equality] re-encode error: {error}"));
                        }
                    }
                }
            }
            Err(error) => failures.push(format!("[{name}/roundtrip] wire_decode error: {error:?}")),
        }

        // 6. Strict decode refuses the named bytes (string identifier).
        match wire_decode::<DbResponse>(&named) {
            Ok(_) => failures.push(format!(
                "[{name}/strict-refusal] wire_decode ACCEPTED the named bytes"
            )),
            Err(error) => {
                if !typed_error_contract::matches(&error, Expected::InvalidIdentifier) {
                    failures.push(format!(
                        "[{name}/strict-refusal] expected InvalidIdentifier, got {error:?}"
                    ));
                }
            }
        }

        // 7. The normal named codec refuses the numeric bytes (the buffered
        //    integer tag key never matches the string `kind` tag).
        if rmp_serde::from_slice::<DbResponse>(&numeric).is_ok() {
            failures.push(format!(
                "[{name}/named-refusal] from_slice ACCEPTED the numeric bytes"
            ));
        }

        // 8. Unit variants also decode from the `{id: nil}` map form.
        if is_unit {
            let nil_form = [0x81, id, 0xc0];
            match wire_decode::<DbResponse>(&nil_form) {
                Ok(decoded) => {
                    if variant_name(&decoded) != name {
                        failures.push(format!(
                            "[{name}/nil-form] {{id: nil}} decoded as {} instead",
                            variant_name(&decoded)
                        ));
                    }
                }
                Err(error) => failures.push(format!(
                    "[{name}/nil-form] wire_decode of {{id: nil}} error: {error:?}"
                )),
            }
        }

        // Wire mode must not leak between samples.
        if is_wire_mode() {
            failures.push(format!("[{name}/mode-leak] wire mode left installed"));
        }
    }

    assert!(
        failures.is_empty(),
        "DbResponse root-oracle failures ({}):\n{}",
        failures.len(),
        failures.join("\n")
    );
}
