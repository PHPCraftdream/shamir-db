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
use crate::batch::{EdgeKind, InternerDelta};
use crate::read::{DdlOpKind, DdlOpState, DdlOpStatus, QueryRecord, QueryResult};
use crate::wire::codec::tests::derive::typed_error_contract::{self, Expected};
use crate::wire::codec::{is_wire_mode, wire_decode, wire_encode};
use crate::wire::{
    ApiTokenChannels, ApiTokenMode, ApiTokenView, CreatedApiToken, CursorId, DbResponse,
    OperatorStatus, ReplResponse, StatusReplication, StatusRepository, StatusRole,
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
                fault: Box::new(crate::wire::WireFault::code(
                    crate::wire::WireFaultCode::Internal,
                )),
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
                fault: Box::new(crate::wire::WireFault::code(
                    crate::wire::WireFaultCode::Internal,
                )),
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
                page: Box::new(QueryResult::default()),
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

// Populated BatchResponse numeric body: BATCH_RESPONSE_NUMERIC.len() = 60.
// Recount (1): 87 header | 00 07 id | 01 81 a1"u" 81 01 90 results |
// 02 90 plan | 03 81 a1"o" 81 a1"u" 01 edge | 04 05 time | 05 <TXI 22> |
// 06 <DELTA 9> = 1+2+7+2+8+2+23+15 = 60. Recount (2): 1 + 2 + (1+3+3) + 2 +
// (4+4) + 2 + (1+22) + (1+5+9) = 60 bytes for const BATCH_RESPONSE_NUMERIC.
/// BATCH_RESPONSE_NUMERIC_LEN: the 60-byte numeric body length.
const BATCH_RESPONSE_NUMERIC_LEN: usize = 60;
const BATCH_RESPONSE_NUMERIC: &[u8] = &[
    0x87, 0x00, 0x07, 0x01, 0x81, 0xa1, b'u', 0x81, 0x01, 0x90, 0x02, 0x90, 0x03, 0x81, 0xa1, b'o',
    0x81, 0xa1, b'u', 0x01, 0x04, 0x05, 0x05, 0x86, 0x00, 0x01, 0x01, 0xa9, b'c', b'o', b'm', b'm',
    b'i', b't', b't', b'e', b'd', 0x05, 0x29, 0x06, 0x2a, 0x07, 0xc3, 0x08, 0x00, 0x06, 0x81, 0xa3,
    b'd', b'b', b'0', 0x82, 0x00, 0x03, 0x01, 0x91, 0x92, 0x01, 0xa1, b'n',
]; // 60 bytes
   // TransactionInfo::committed(1, 41, 42, true): six written fields; ids
   // 2/3/4 (reason/abort_code/error) are skipped. TXI_NUMERIC.len() = 22.
   // Recount (1): 86 | 00 01 | 01 a9"committed" | 05 29 | 06 2a | 07 c3 |
   // 08 00 = 1+2+11+2+2+2+2 = 22. Recount (2): 1+(1+1)+(1+1+9)+(1+1)+(1+1)+
   // (1+1)+(1+1) = 22 bytes for const TXI_NUMERIC.
const TXI_NUMERIC_LEN: usize = 22;
const TXI_NUMERIC: &[u8] = &[
    0x86, 0x00, 0x01, 0x01, 0xa9, b'c', b'o', b'm', b'm', b'i', b't', b't', b'e', b'd', 0x05, 0x29,
    0x06, 0x2a, 0x07, 0xc3, 0x08, 0x00,
]; // 22 bytes
   // InternerDelta {epoch: 3, entries: [(1, "n")]}: DELTA_NUMERIC.len() = 9.
   // Recount (1): 82 | 00 03 epoch | 01 91 92 01 a1"n" entries = 1+2+6 = 9.
   // Recount (2): map header 1 + epoch pair 2 + entries pair 6 = 9 bytes for
   // the const DELTA_NUMERIC.
const DELTA_NUMERIC_LEN: usize = 9;
const DELTA_NUMERIC: &[u8] = &[0x82, 0x00, 0x03, 0x01, 0x91, 0x92, 0x01, 0xa1, b'n']; // 9 bytes
                                                                                      // Full enum frames: WireCodec wraps a named variant as {id: payload} where
                                                                                      // the one-field Ref payload struct serializes as the ONE-ENTRY map
                                                                                      // {0: response}, so each frame is 81 <id> 81 00 <60-byte body> = 64 bytes.
                                                                                      // Recount (1): 81 03 | 81 00 | BATCH_RESPONSE_NUMERIC(60) = 2+2+60 = 64.
                                                                                      // Recount (2): root map + variant id 3 + payload map + field id 0 + body
                                                                                      // = 1+1+1+1+60 = 64 bytes for const DB_RESPONSE_BATCH_NUMERIC.
const DB_RESPONSE_BATCH_NUMERIC_LEN: usize = 64;
const DB_RESPONSE_BATCH_NUMERIC: &[u8] = &[
    0x81, 0x03, 0x81, 0x00, 0x87, 0x00, 0x07, 0x01, 0x81, 0xa1, b'u', 0x81, 0x01, 0x90, 0x02, 0x90,
    0x03, 0x81, 0xa1, b'o', 0x81, 0xa1, b'u', 0x01, 0x04, 0x05, 0x05, 0x86, 0x00, 0x01, 0x01, 0xa9,
    b'c', b'o', b'm', b'm', b'i', b't', b't', b'e', b'd', 0x05, 0x29, 0x06, 0x2a, 0x07, 0xc3, 0x08,
    0x00, 0x06, 0x81, 0xa3, b'd', b'b', b'0', 0x82, 0x00, 0x03, 0x01, 0x91, 0x92, 0x01, 0xa1, b'n',
]; // 64 bytes
   // TxBatch is declaration id 16; same 64-byte wrapper shape.
   // Recount (1): 81 10 | 81 00 | body(60) = 2+2+60 = 64. Recount (2):
   // 1+1+1+1+60 = 64 bytes for const DB_RESPONSE_TX_BATCH_NUMERIC.
const DB_RESPONSE_TX_BATCH_NUMERIC_LEN: usize = 64;
const DB_RESPONSE_TX_BATCH_NUMERIC: &[u8] = &[
    0x81, 0x10, 0x81, 0x00, 0x87, 0x00, 0x07, 0x01, 0x81, 0xa1, b'u', 0x81, 0x01, 0x90, 0x02, 0x90,
    0x03, 0x81, 0xa1, b'o', 0x81, 0xa1, b'u', 0x01, 0x04, 0x05, 0x05, 0x86, 0x00, 0x01, 0x01, 0xa9,
    b'c', b'o', b'm', b'm', b'i', b't', b't', b'e', b'd', 0x05, 0x29, 0x06, 0x2a, 0x07, 0xc3, 0x08,
    0x00, 0x06, 0x81, 0xa3, b'd', b'b', b'0', 0x82, 0x00, 0x03, 0x01, 0x91, 0x92, 0x01, 0xa1, b'n',
]; // 64 bytes
   // Holes-only body: fields 0 id, 1 results, 2 plan, 4 time; 3/5/6 skipped.
   // Recount (1): 84 | 00 07 | 01 80 | 02 90 | 04 05 = 1+2+2+2+2 = 9.
   // Recount (2): four (key,value) pairs of 2 bytes + header = 9 bytes for
   // const BATCH_RESPONSE_MIN_NUMERIC.
const BATCH_RESPONSE_MIN_NUMERIC_LEN: usize = 9;
const BATCH_RESPONSE_MIN_NUMERIC: &[u8] = &[0x84, 0x00, 0x07, 0x01, 0x80, 0x02, 0x90, 0x04, 0x05]; // 9 bytes
                                                                                                   // Recount (1): 81 03 81 00 | BATCH_RESPONSE_MIN_NUMERIC(9) = 4+9 = 13.
                                                                                                   // Recount (2): 1+1+1+1+9 = 13 bytes for const DB_RESPONSE_BATCH_MIN_NUMERIC.
const DB_RESPONSE_BATCH_MIN_NUMERIC_LEN: usize = 13;
const DB_RESPONSE_BATCH_MIN_NUMERIC: &[u8] = &[
    0x81, 0x03, 0x81, 0x00, 0x84, 0x00, 0x07, 0x01, 0x80, 0x02, 0x90, 0x04, 0x05,
]; // 13 bytes
   // Recount (1): 81 10 81 00 | body(9) = 4+9 = 13. Recount (2): 1+1+1+1+9 =
   // 13 bytes for const DB_RESPONSE_TX_BATCH_MIN_NUMERIC.
const DB_RESPONSE_TX_BATCH_MIN_NUMERIC_LEN: usize = 13;
const DB_RESPONSE_TX_BATCH_MIN_NUMERIC: &[u8] = &[
    0x81, 0x10, 0x81, 0x00, 0x84, 0x00, 0x07, 0x01, 0x80, 0x02, 0x90, 0x04, 0x05,
]; // 13 bytes
   // Malformed nested QueryResult: the wrapper still decodes (81 03 81 00);
   // the failure happens inside `results` where {"u": {}} lacks `records`.
   // Recount (1): 81 03 81 00 84 | 00 07 | 01 81 a1"u" 80 | 02 90 | 04 05 =
   // 4+1+2+5+2+2 = 16. Recount (2): 4 wrapper bytes + body map header + four
   // pairs (2+5+2+2) = 16 bytes for const BATCH_RESPONSE_BROKEN_NUMERIC.
const BATCH_RESPONSE_BROKEN_NUMERIC_LEN: usize = 16;
const BATCH_RESPONSE_BROKEN_NUMERIC: &[u8] = &[
    0x81, 0x03, 0x81, 0x00, 0x84, 0x00, 0x07, 0x01, 0x81, 0xa1, b'u', 0x80, 0x02, 0x90, 0x04, 0x05,
]; // 16 bytes

/// The populated response value shared by the Batch and TxBatch goldens:
/// id Int(7); results {"u": {records: []}}; empty execution_plan;
/// edge_provenance {"o": {"u": DataFlow}}; execution_time_us 5;
/// transaction TransactionInfo::committed(1, 41, 42, true); interner_delta
/// {"db0": InternerDelta {epoch: 3, entries: [(1, "n")]}.
fn populated_batch_response() -> BatchResponse {
    let mut results = TMap::default();
    results.insert("u".to_string(), QueryResult::default());
    let mut edge = TMap::default();
    let mut inner = TMap::default();
    inner.insert("u".to_string(), EdgeKind::DataFlow);
    edge.insert("o".to_string(), inner);
    let mut delta = TMap::default();
    delta.insert(
        "db0".to_string(),
        InternerDelta {
            epoch: 3,
            entries: vec![(1, "n".to_string())],
        },
    );
    BatchResponse {
        id: QueryValue::Int(7),
        results,
        execution_plan: Vec::new(),
        edge_provenance: edge,
        execution_time_us: 5,
        transaction: Some(TransactionInfo::committed(1, 41, 42, true)),
        interner_delta: delta,
    }
}

fn minimal_batch_response() -> BatchResponse {
    BatchResponse {
        id: QueryValue::Int(7),
        execution_time_us: 5,
        ..batch_response()
    }
}

/// Named pieces, composed from string-keyed fragments and checked against
/// the real named encoder.
/// POPULATED_RESPONSE_NAMED_LEN: the composed named body is 245 bytes.
const POPULATED_RESPONSE_NAMED_LEN: usize = 245;
fn populated_response_named() -> Vec<u8> {
    // QueryResult::default(): {records: []} — qr literal is 10 bytes;
    // recount (1): 81 a7"records" 90 = 1+8+1 = 10; recount (2): map header
    // + fixstr marker + 7 key bytes + empty array = 10.
    let qr = [0x81, 0xa7, b'r', b'e', b'c', b'o', b'r', b'd', b's', 0x90].to_vec();
    assert_eq!(
        rmp_serde::to_vec_named(&QueryResult::default()).unwrap(),
        qr
    );
    // TransactionInfo::committed(1, 41, 42, true): six written fields —
    // the txi literal is 99 bytes; recount (1): 86 | a5"tx_id" 01 |
    // a6"status" a9"committed" | b0"snapshot_version" 29 | ae"commit_version"
    // 2a | ac"materialized" c3 | aa"visibility" 81 a5"state" a7"visible" =
    // 1+7+17+18+16+14+26 = 99; recount (2): header + six pairs
    // (7+17+18+16+14+26) = 99.
    let txi = [
        0x86, 0xa5, b't', b'x', b'_', b'i', b'd', 0x01, 0xa6, b's', b't', b'a', b't', b'u', b's',
        0xa9, b'c', b'o', b'm', b'm', b'i', b't', b't', b'e', b'd', 0xb0, b's', b'n', b'a', b'p',
        b's', b'h', b'o', b't', b'_', b'v', b'e', b'r', b's', b'i', b'o', b'n', 0x29, 0xae, b'c',
        b'o', b'm', b'm', b'i', b't', b'_', b'v', b'e', b'r', b's', b'i', b'o', b'n', 0x2a, 0xac,
        b'm', b'a', b't', b'e', b'r', b'i', b'a', b'l', b'i', b'z', b'e', b'd', 0xc3, 0xaa, b'v',
        b'i', b's', b'i', b'b', b'i', b'l', b'i', b't', b'y', 0x81, 0xa5, b's', b't', b'a', b't',
        b'e', 0xa7, b'v', b'i', b's', b'i', b'b', b'l', b'e',
    ]
    .to_vec();
    assert_eq!(
        rmp_serde::to_vec_named(&TransactionInfo::committed(1, 41, 42, true)).unwrap(),
        txi
    );
    // InternerDelta {epoch: 3, entries: [(1, "n")]} — the delta literal is
    // 21 bytes; recount (1): 82 a5"epoch" 03 a7"entries" 91 92 01 a1"n" =
    // 1+6+1+8+1+1+1+2 = 21; recount (2): header + two pairs (7+10) + tuple
    // (1+1+1+2) = 21.
    let delta = [
        0x82, 0xa5, b'e', b'p', b'o', b'c', b'h', 0x03, 0xa7, b'e', b'n', b't', b'r', b'i', b'e',
        b's', 0x91, 0x92, 0x01, 0xa1, b'n',
    ]
    .to_vec();
    let named = [
        // BatchResponse: seven written fields.
        0x87, 0xa2, b'i', b'd', 0x07, 0xa7, b'r', b'e', b's', b'u', b'l', b't', b's', 0x81, 0xa1,
        b'u',
    ]
    .iter()
    .copied()
    .chain(qr.iter().copied())
    .chain([
        0xae, b'e', b'x', b'e', b'c', b'u', b't', b'i', b'o', b'n', b'_', b'p', b'l', b'a', b'n',
        0x90, 0xaf, b'e', b'd', b'g', b'e', b'_', b'p', b'r', b'o', b'v', b'e', b'n', b'a', b'n',
        b'c', b'e', 0x81, 0xa1, b'o', 0x81, 0xa1, b'u', 0xa9, b'd', b'a', b't', b'a', b'_', b'f',
        b'l', b'o', b'w', 0xb1, b'e', b'x', b'e', b'c', b'u', b't', b'i', b'o', b'n', b'_', b't',
        b'i', b'm', b'e', b'_', b'u', b's', 0x05, 0xab, b't', b'r', b'a', b'n', b's', b'a', b'c',
        b't', b'i', b'o', b'n',
    ])
    .chain(txi.iter().copied())
    .chain([
        0xae, b'i', b'n', b't', b'e', b'r', b'n', b'e', b'r', b'_', b'd', b'e', b'l', b't', b'a',
        0x81, 0xa3, b'd', b'b', b'0',
    ])
    .chain(delta.iter().copied())
    .collect::<Vec<u8>>();
    // Recount (1) — the composed named body is 245 bytes: 87 header (1) |
    // id pair 4 | results 8+13 | plan 16 | edge 16+16 | time 19 |
    // transaction 12+99 | interner 15+26 = 1+4+21+16+32+19+111+41 = 245.
    // Recount (2): header 1 + 4 + (8+13) + 16 + 32 + 19 + (12+99) +
    // (15+26) = 245 (named.len() asserted against the real encoder below).
    assert_eq!(named.len(), POPULATED_RESPONSE_NAMED_LEN);
    named
}

const DB_RESPONSE_NAMED_BATCH_LEN: usize = 266;
const DB_RESPONSE_NAMED_TX_BATCH_LEN: usize = 269;
fn db_response_named(kind: &[u8]) -> Vec<u8> {
    // The outer {"kind":..,"response":..} map adds 21 bytes for Batch and
    // 24 for TxBatch (DB_RESPONSE_NAMED_BATCH_LEN / DB_RESPONSE_NAMED_TX_BATCH_LEN
    // above).
    [0x82, 0xa4, b'k', b'i', b'n', b'd']
        .iter()
        .copied()
        .chain(kind.iter().copied())
        .chain([0xa8, b'r', b'e', b's', b'p', b'o', b'n', b's', b'e'])
        .chain(populated_response_named().iter().copied())
        .collect()
}

#[test]
fn db_response_batch_and_tx_batch_have_exact_numeric_and_named_bytes() {
    // Numeric: Batch is declaration id 3, TxBatch id 16 — both wrap the
    // SAME 60-byte BatchResponse payload as {id: {0: body}} (64-byte
    // frames); the one-field Ref payload struct contributes 81 00.
    let value = populated_batch_response();
    assert_eq!(wire_encode(&value).unwrap(), BATCH_RESPONSE_NUMERIC);
    assert_eq!(BATCH_RESPONSE_NUMERIC.len(), BATCH_RESPONSE_NUMERIC_LEN);
    // The transaction subframe really is the six-field committed map with
    // the {state: "visible"} wire form replaced by the bare unit id 0.
    assert_eq!(
        wire_encode(&TransactionInfo::committed(1, 41, 42, true)).unwrap(),
        TXI_NUMERIC
    );
    assert_eq!(TXI_NUMERIC.len(), TXI_NUMERIC_LEN);
    assert_eq!(
        wire_encode(&InternerDelta {
            epoch: 3,
            entries: vec![(1, "n".to_string())]
        })
        .unwrap(),
        DELTA_NUMERIC
    );
    assert_eq!(DELTA_NUMERIC.len(), DELTA_NUMERIC_LEN);
    assert_eq!(
        wire_encode(&DbResponse::Batch {
            response: value.clone()
        })
        .unwrap(),
        DB_RESPONSE_BATCH_NUMERIC
    );
    assert_eq!(
        DB_RESPONSE_BATCH_NUMERIC.len(),
        DB_RESPONSE_BATCH_NUMERIC_LEN
    );
    assert_eq!(
        wire_encode(&DbResponse::TxBatch {
            response: value.clone()
        })
        .unwrap(),
        DB_RESPONSE_TX_BATCH_NUMERIC
    );
    assert_eq!(
        DB_RESPONSE_TX_BATCH_NUMERIC.len(),
        DB_RESPONSE_TX_BATCH_NUMERIC_LEN
    );

    // Named: {"kind":"batch"|"tx_batch","response":<245-byte named body>};
    // the outer map adds 21 bytes for Batch (82 header, "kind" 5, "batch" 6,
    // "response" 9) and 24 bytes for TxBatch ("tx_batch" 9): 266 / 269.
    assert_eq!(
        rmp_serde::to_vec_named(&value).unwrap(),
        populated_response_named()
    );
    let named_batch = db_response_named(&[0xa5, b'b', b'a', b't', b'c', b'h']);
    let named_tx = db_response_named(&[0xa8, b't', b'x', b'_', b'b', b'a', b't', b'c', b'h']);
    assert_eq!(
        rmp_serde::to_vec_named(&DbResponse::Batch {
            response: value.clone()
        })
        .unwrap(),
        named_batch
    );
    assert_eq!(named_batch.len(), DB_RESPONSE_NAMED_BATCH_LEN);
    assert_eq!(
        rmp_serde::to_vec_named(&DbResponse::TxBatch {
            response: value.clone()
        })
        .unwrap(),
        named_tx
    );
    assert_eq!(named_tx.len(), DB_RESPONSE_NAMED_TX_BATCH_LEN);

    // Roundtrips identify the variants and re-encode to the same bytes.
    match wire_decode::<DbResponse>(DB_RESPONSE_BATCH_NUMERIC) {
        Ok(decoded) => {
            assert_eq!(variant_name(&decoded), "Batch");
            if let DbResponse::Batch { response } = decoded {
                assert_eq!(response, value);
                assert_eq!(
                    wire_encode(&DbResponse::Batch { response }).unwrap(),
                    DB_RESPONSE_BATCH_NUMERIC
                );
            } else {
                panic!("expected Batch");
            }
        }
        Err(error) => panic!("decode error: {error:?}"),
    }
    match wire_decode::<DbResponse>(DB_RESPONSE_TX_BATCH_NUMERIC) {
        Ok(decoded) => {
            assert_eq!(variant_name(&decoded), "TxBatch");
            if let DbResponse::TxBatch { response } = decoded {
                assert_eq!(response, value);
                assert_eq!(
                    wire_encode(&DbResponse::TxBatch { response }).unwrap(),
                    DB_RESPONSE_TX_BATCH_NUMERIC
                );
            } else {
                panic!("expected TxBatch");
            }
        }
        Err(error) => panic!("decode error: {error:?}"),
    }

    // The strict codec refuses the named bytes; the named codec refuses the
    // numeric bytes.
    assert!(matches!(
        wire_decode::<DbResponse>(&named_batch),
        Err(e) if typed_error_contract::matches(&e, Expected::InvalidIdentifier)
    ));
    assert!(rmp_serde::from_slice::<DbResponse>(DB_RESPONSE_BATCH_NUMERIC).is_err());
    assert!(!is_wire_mode());
}

#[test]
fn db_response_batch_minimal_frame_and_typed_rejects() {
    // Holes-only frame: optional maps skipped (results/execution_plan/
    // execution_time_us stay: 0, 1, 2, 4; holes at 3, 5, 6). 9-byte payload.
    let value = minimal_batch_response();
    assert_eq!(wire_encode(&value).unwrap(), BATCH_RESPONSE_MIN_NUMERIC);
    assert_eq!(
        BATCH_RESPONSE_MIN_NUMERIC.len(),
        BATCH_RESPONSE_MIN_NUMERIC_LEN
    );
    assert_eq!(
        wire_encode(&DbResponse::Batch {
            response: value.clone()
        })
        .unwrap(),
        DB_RESPONSE_BATCH_MIN_NUMERIC
    );
    assert_eq!(
        DB_RESPONSE_BATCH_MIN_NUMERIC.len(),
        DB_RESPONSE_BATCH_MIN_NUMERIC_LEN
    );
    assert_eq!(
        wire_encode(&DbResponse::TxBatch {
            response: value.clone()
        })
        .unwrap(),
        DB_RESPONSE_TX_BATCH_MIN_NUMERIC
    );
    assert_eq!(
        DB_RESPONSE_TX_BATCH_MIN_NUMERIC.len(),
        DB_RESPONSE_TX_BATCH_MIN_NUMERIC_LEN
    );
    let decoded = wire_decode::<DbResponse>(DB_RESPONSE_TX_BATCH_MIN_NUMERIC).unwrap();
    if let DbResponse::TxBatch { response } = decoded {
        assert_eq!(response, value);
    } else {
        panic!("expected TxBatch");
    }

    // Typed rejects for malformed payloads.
    fn reject(bytes: &[u8], expected: Expected) {
        let error =
            wire_decode::<DbResponse>(bytes).expect_err("invalid frame unexpectedly decoded");
        assert!(
            typed_error_contract::matches(&error, expected),
            "{bytes:02x?} gave {error:?}, expected {expected:?}"
        );
        assert!(!is_wire_mode(), "wire mode must be restored after errors");
    }
    // QueryResult inside `results` missing the REQUIRED `records` field.
    assert_eq!(
        BATCH_RESPONSE_BROKEN_NUMERIC.len(),
        BATCH_RESPONSE_BROKEN_NUMERIC_LEN
    );
    reject(BATCH_RESPONSE_BROKEN_NUMERIC, Expected::Decode);
    // Root payload scalar instead of the BatchResponse map -> Decode.
    reject(&[0x81, 0x03, 0x07], Expected::Decode);
    // Root payload positional array -> PositionalStruct (strict_ids.rs
    // rejection; not an `Expected` variant).
    let positional = [0x81, 0x03, 0x94, 0x07, 0x80, 0x90, 0x05];
    assert!(matches!(
        wire_decode::<DbResponse>(&positional),
        Err(crate::wire::codec::StrictIdsError::PositionalStruct)
    ));
    assert!(!is_wire_mode());
}
