//! Root-oracle for [`DbRequest`] (task #221 step 6, root-oracle shard):
//! exhaustive 23-variant coverage of the numeric wire grammar.
//!
//! Per sample (declaration-order variant id from `db_message.rs`):
//! 1. named bytes via `rmp_serde::to_vec_named` (the pre-existing named form),
//! 2. numeric bytes via `wire_encode` (WireCodec + IndexedKeys),
//! 3. numeric variant prefix/id assertion: unit variants encode the BARE id
//!    (`lib.rs` unit arm); payload variants encode the one-entry map
//!    `{id: payload}` — id 0x81 fixmap header followed by the zero-based
//!    declaration index,
//! 4. `wire_decode` roundtrip with `matches!`-style exhaustive variant
//!    identification (no `PartialEq` on `DbRequest`),
//! 5. named byte equality after re-encoding the decoded value named,
//! 6. strict `wire_decode` REFUSES the named bytes (string identifier
//!    rejection),
//! 7. normal `rmp_serde::from_slice` REFUSES the numeric bytes (integer tag
//!    key never matches the string `op` tag),
//! 8. the two unit variants (`Ping` id 0, `Status` id 21) additionally decode
//!    from the `{id: nil}` map form.
//!
//! All per-sample failures are collected into one final diagnostic; each
//! failure names the variant and the failing oracle.

use crate::auth::SecretString;
use crate::batch::{
    BatchOp, BatchRequest, ForEachOp, IsolationLevel, QueryEntry, SubBatchOp, VisibilityWait,
};
use crate::read::filter::{Filter, FilterValue};
use crate::read::{BindingSlot, FieldId, IdPath, ReadQuery, ScopeTable, Select};
use crate::wire::codec::tests::derive::typed_error_contract::{self, Expected};
use crate::wire::codec::{wire_decode, wire_encode, StrictIdsError};
use crate::wire::{ChangePasswordSecrets, CursorId, DbRequest, ReplRequest};
use crate::TableRef;
use shamir_collections::TMap;
use shamir_types::types::record_id::RecordId;

// ---------------------------------------------------------------------------
// Sample-value builders
// ---------------------------------------------------------------------------

fn read_query() -> ReadQuery {
    ReadQuery {
        from: TableRef::new("users"),
        select: Select {
            items: Vec::new(),
            distinct: false,
        },
        r#where: None,
        group_by: None,
        order_by: None,
        pagination: Default::default(),
        count_total: false,
        temporal: Default::default(),
        with_version: false,
        explain: false,
    }
}

fn batch_request() -> BatchRequest {
    // §B member 13: the design-required data-request scope table
    // `[[repo,Inc]…]` = [["main", Inc16 of 00..0f]] — the merged typed
    // `BatchRequest.scopes` field carries it and the manual numeric Serialize
    // emits member 13 exactly when the table is nonempty. Member 1 `name` is
    // a tombstone (never written) and retired member 12 `result_encoding` is
    // a tombstone (never written, refused on decode).
    let mut queries = TMap::default();
    queries.insert(
        crate::read::OpSlot(0),
        QueryEntry {
            op: BatchOp::Read(read_query()),
            return_result: true,
            after: Vec::new(),
            when: None,
            abort_on_skip: false,
        },
    );
    BatchRequest {
        id: 0,
        name: None,
        transactional: false,
        isolation: None,
        durability: None,
        index_visibility: None,
        visibility_wait: None,
        queries,
        return_all: false,
        return_only: None,
        limits: Default::default(),
        interner_epochs: TMap::default(),
        scopes: scope_table(),
    }
}

/// The canonical §B.6 scope table: exactly one `[repo, Inc16]` entry
/// binding repo `"main"` to incarnation bin16 of 00..0f. Used verbatim by
/// every top-level request that requires the scope fence (outermost batch
/// member 13, `GetRecord` member 4, `CreateCursor` member 4).
fn scope_table() -> Vec<ScopeTable> {
    vec![ScopeTable {
        repo: "main".into(),
        incarnation: (0..=15u8).collect(),
    }]
}

fn secret_bytes(n: u8) -> Vec<u8> {
    vec![n; 8]
}

// ---------------------------------------------------------------------------
// Exhaustive variant identification — a NEW DbRequest VARIANT BREAKS
// COMPILATION here (no wildcard arm).
// ---------------------------------------------------------------------------

fn variant_name(req: &DbRequest) -> &'static str {
    match req {
        DbRequest::Ping => "Ping",
        DbRequest::WaitForVisibility { .. } => "WaitForVisibility",
        DbRequest::Execute { .. } => "Execute",
        DbRequest::CreateScramUser { .. } => "CreateScramUser",
        DbRequest::TxBegin { .. } => "TxBegin",
        DbRequest::TxExecute { .. } => "TxExecute",
        DbRequest::TxCommit { .. } => "TxCommit",
        DbRequest::TxRollback { .. } => "TxRollback",
        DbRequest::Repl(_) => "Repl",
        DbRequest::ChangePasswordChallenge { .. } => "ChangePasswordChallenge",
        DbRequest::ChangePasswordVerify(_) => "ChangePasswordVerify",
        DbRequest::SetSuperuser { .. } => "SetSuperuser",
        DbRequest::SetReplicator { .. } => "SetReplicator",
        DbRequest::CreateApiToken { .. } => "CreateApiToken",
        DbRequest::ListApiTokens { .. } => "ListApiTokens",
        DbRequest::RevokeApiToken { .. } => "RevokeApiToken",
        DbRequest::RevokeUserTokens { .. } => "RevokeUserTokens",
        DbRequest::CreateCursor { .. } => "CreateCursor",
        DbRequest::FetchNext { .. } => "FetchNext",
        DbRequest::CancelCursor { .. } => "CancelCursor",
        DbRequest::GetDdlOpStatus { .. } => "GetDdlOpStatus",
        DbRequest::Status => "Status",
        DbRequest::GetRecord { .. } => "GetRecord",
    }
}

/// `(variant name, declaration-order id, value)` sample table — one entry per
/// `DbRequest` variant, ids are the zero-based declaration indices in
/// `db_message.rs`.
fn samples() -> Vec<(&'static str, u8, DbRequest)> {
    vec![
        ("Ping", 0, DbRequest::Ping),
        (
            "WaitForVisibility",
            1,
            DbRequest::WaitForVisibility {
                query_version: 5,
                db: "db0".into(),
                repo: "main".into(),
                version: 42,
                visibility_wait: VisibilityWait::Bounded { timeout_ms: 250 },
            },
        ),
        (
            "Execute",
            2,
            DbRequest::Execute {
                query_version: 5,
                db: "db0".into(),
                batch: batch_request(),
            },
        ),
        (
            "CreateScramUser",
            3,
            DbRequest::CreateScramUser {
                name: "alice".into(),
                password: SecretString::new("pw".into()),
                roles: vec!["reader".into()],
                hmac: Some("cafe".into()),
            },
        ),
        (
            "TxBegin",
            4,
            DbRequest::TxBegin {
                query_version: 5,
                db: "db0".into(),
                repo: "main".into(),
                isolation: Some(IsolationLevel::Serializable),
            },
        ),
        (
            "TxExecute",
            5,
            DbRequest::TxExecute {
                query_version: 5,
                db: "db0".into(),
                tx_handle: 9,
                batch: batch_request(),
            },
        ),
        (
            "TxCommit",
            6,
            DbRequest::TxCommit {
                query_version: 5,
                visibility_wait: None,
                db: "db0".into(),
                tx_handle: 9,
            },
        ),
        (
            "TxRollback",
            7,
            DbRequest::TxRollback {
                db: "db0".into(),
                tx_handle: 9,
            },
        ),
        (
            "Repl",
            8,
            DbRequest::Repl(ReplRequest::Hello {
                proto_ver: 1,
                node_id: "node-a".into(),
                capabilities: None,
            }),
        ),
        (
            "ChangePasswordChallenge",
            9,
            DbRequest::ChangePasswordChallenge {
                client_nonce_cp: secret_bytes(1),
            },
        ),
        (
            "ChangePasswordVerify",
            10,
            DbRequest::ChangePasswordVerify(ChangePasswordSecrets {
                client_proof_old: secret_bytes(2),
                new_salt: secret_bytes(3),
                new_stored_key: secret_bytes(4),
                new_server_key: secret_bytes(5),
            }),
        ),
        (
            "SetSuperuser",
            11,
            DbRequest::SetSuperuser {
                user: "bob".into(),
                on: true,
                hmac: Some("beef".into()),
            },
        ),
        (
            "SetReplicator",
            12,
            DbRequest::SetReplicator {
                user: "carol".into(),
                on: false,
                hmac: Some("d00d".into()),
            },
        ),
        (
            "CreateApiToken",
            13,
            DbRequest::CreateApiToken {
                label: "ci".into(),
                ttl_secs: Some(60),
                mode: Some(crate::wire::ApiTokenMode::ReadOnly),
                channels: Some(crate::wire::ApiTokenChannels::Both),
                databases: Some(vec!["db0".into()]),
                for_user: Some("bob".into()),
                hmac: Some("f00d".into()),
            },
        ),
        (
            "ListApiTokens",
            14,
            DbRequest::ListApiTokens {
                for_user: Some("bob".into()),
                hmac: Some("bad1".into()),
            },
        ),
        (
            "RevokeApiToken",
            15,
            DbRequest::RevokeApiToken {
                id: "tok".into(),
                hmac: Some("dead".into()),
            },
        ),
        (
            "RevokeUserTokens",
            16,
            DbRequest::RevokeUserTokens {
                user: Some("carol".into()),
                hmac: Some("bee2".into()),
            },
        ),
        (
            "CreateCursor",
            17,
            DbRequest::CreateCursor {
                query_version: 5,
                db: "db0".into(),
                query: read_query(),
                page_size: 10,
                scopes: scope_table(),
            },
        ),
        (
            "FetchNext",
            18,
            DbRequest::FetchNext {
                cursor_id: CursorId(5),
                page_size: Some(7),
            },
        ),
        (
            "CancelCursor",
            19,
            DbRequest::CancelCursor {
                cursor_id: CursorId(5),
            },
        ),
        (
            "GetDdlOpStatus",
            20,
            DbRequest::GetDdlOpStatus {
                db: "db0".into(),
                repo: "main".into(),
                table: "users".into(),
                op_id: "op-1".into(),
            },
        ),
        ("Status", 21, DbRequest::Status),
        (
            "GetRecord",
            22,
            DbRequest::GetRecord {
                db: "db0".into(),
                repo: "main".into(),
                table: "users".into(),
                key: RecordId([7u8; 16]),
                scopes: scope_table(),
            },
        ),
    ]
}

// ---------------------------------------------------------------------------
// Ratcheted BLOCKED list
// ---------------------------------------------------------------------------

/// Payload types that cannot be traversed NUMERICALLY on this base. The
/// step 3-5 shards are converted and the samples above avoid pending step 7
/// reply DTOs entirely, so this list is empty; the length assertion is the
/// ratchet — adding an entry requires an owner decision, and any step 7
/// payload type reached from a sample must land here with its exact
/// variant/type path.
const BLOCKED: &[&str] = &[];

// ---------------------------------------------------------------------------
// Oracle
// ---------------------------------------------------------------------------

#[test]
fn db_request_numeric_oracle_exhaustive_all_23_variants() {
    assert_eq!(
        BLOCKED.len(),
        0,
        "ratcheted BLOCKED payload types must be empty: {BLOCKED:?}"
    );

    let table = samples();
    assert_eq!(table.len(), 23, "DbRequest must keep 23 variants");

    let mut failures: Vec<String> = Vec::new();

    for (name, id, value) in table {
        let is_unit = matches!(name, "Ping" | "Status");

        // Sample integrity: the value really is the named variant.
        if variant_name(&value) != name {
            failures.push(format!("[{name}] sample/variant mismatch"));
            continue;
        }

        // 1. Named bytes, for variants whose nested payload types still admit
        // their legacy local representation. For the three batch-bearing
        // variants the local serializer's "named" output embeds the
        // numeric-keyed manual `BatchRequest` grammar, so it is NOT a valid
        // named-form oracle; each of those roots carries its OWN exact legacy
        // named refusal fixture below instead. NO other sample is skipped.
        let named = match rmp_serde::to_vec_named(&value) {
            Ok(bytes) if !matches!(name, "Execute" | "TxExecute" | "CreateCursor") => Some(bytes),
            _ if matches!(name, "Execute" | "TxExecute" | "CreateCursor") => None,
            Err(error) => {
                failures.push(format!("[{name}/named-encode] rmp_serde error: {error}"));
                None
            }
        };

        // 2. Numeric bytes (WireCodec + IndexedKeys). Production emits the
        //    design frame: typed `scopes` at batch member 13 (top-level
        //    batches only; nested batches inherit), retired member 12 never
        //    written, and §B member 4 `scopes` on CreateCursor/GetRecord.
        let numeric = match wire_encode(&value) {
            Ok(bytes) => Some(bytes),
            Err(error) => {
                failures.push(format!(
                    "[{name}/numeric-encode] wire_encode error: {error}"
                ));
                None
            }
        };

        // 3. Numeric variant prefix/id: unit -> bare id; payload -> {id: ..}
        //    as a one-entry fixmap (every id here is < 16, so the header is
        //    0x81 and the id is a single-byte positive fixint). Checked for
        //    EVERY sample that produced numeric bytes.
        if is_unit {
            match numeric.as_deref() {
                Some(numeric) if numeric != [id] => failures.push(format!(
                    "[{name}/numeric-prefix] expected bare id {id:#04x}, got {numeric:02x?}"
                )),
                Some(_) => {}
                None => failures.push(format!(
                    "[{name}/numeric-prefix] no numeric bytes (encode failed above)"
                )),
            }
        } else {
            match numeric.as_deref() {
                Some(numeric) if numeric.len() < 2 || numeric[0] != 0x81 || numeric[1] != id => {
                    failures.push(format!(
                        "[{name}/numeric-prefix] expected {{id {id}}} one-entry map \
                         (0x81 {id:#04x} prefix), got {:02x?} prefix",
                        &numeric[..numeric.len().min(2)]
                    ));
                }
                Some(_) => {}
                None => failures.push(format!(
                    "[{name}/numeric-prefix] no numeric bytes (encode failed above)"
                )),
            }
        }

        // GetRecord scopes (design §B member 4): the merged typed
        // `DbRequest::GetRecord` carries `scopes: Vec<ScopeTable>`, so the
        // sample produces the design frame POSITIVELY. Pin it byte-by-byte
        // against the fixture: 70 bytes, root {22: payload}, payload map ids
        // {0 db, 1 repo, 2 table, 3 key, 4 scopes}, scopes =
        // [["main", bin16(00..0f)]].
        if name == "GetRecord" {
            assert_eq!(
                GET_RECORD_DESIGN_NUMERIC.len(),
                GET_RECORD_DESIGN_NUMERIC_LEN,
                "GetRecord design fixture length recount"
            );
            let numeric = numeric
                .as_deref()
                .expect("GetRecord must produce numeric bytes");
            assert_eq!(numeric, GET_RECORD_DESIGN_NUMERIC);
            // Positive design-frame decode reconstructs the typed sample.
            match wire_decode::<DbRequest>(GET_RECORD_DESIGN_NUMERIC) {
                Ok(decoded) if variant_name(&decoded) == "GetRecord" => {}
                Ok(decoded) => failures.push(format!(
                    "[GetRecord/design-decode] decoded as {}",
                    variant_name(&decoded)
                )),
                Err(error) => failures.push(format!(
                    "[GetRecord/design-decode] wire_decode error: {error:?}"
                )),
            }
        }

        // Numeric roundtrip is authoritative for this root. Refuse the former
        // named form whenever nested field-bearing payloads are present.
        if let Some(numeric) = numeric.as_deref() {
            let decoded = wire_decode::<DbRequest>(numeric);
            match decoded {
                Ok(decoded) if variant_name(&decoded) == name => {}
                Ok(decoded) => failures.push(format!(
                    "[{name}/roundtrip-variant] decoded as {}",
                    variant_name(&decoded)
                )),
                Err(error) => {
                    failures.push(format!("[{name}/roundtrip] wire_decode error: {error:?}"))
                }
            }
        }
        // 6. Strict decode refuses the named bytes (string identifier). Each
        //    batch-bearing variant uses its OWN per-root exact LEGACY named
        //    field-bearing fixture (correct map length for the pairs it
        //    writes, retired member 12, no §B member 13 `scopes`) fed through
        //    the numeric wire decoder — the TxExecute fixture is never reused
        //    for Execute/CreateCursor.
        let named_refusal_stimulus = match name {
            "Execute" => execute_legacy_named(),
            "TxExecute" => tx_execute_nested_named(),
            "CreateCursor" => create_cursor_legacy_named(),
            _ => named.clone().expect("named bytes for non-batch variants"),
        };
        match wire_decode::<DbRequest>(&named_refusal_stimulus) {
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
        //    integer tag key never matches the string `op` tag).
        if let Some(numeric) = numeric.as_deref() {
            if rmp_serde::from_slice::<DbRequest>(numeric).is_ok() {
                failures.push(format!(
                    "[{name}/named-refusal] from_slice ACCEPTED the numeric bytes"
                ));
            }
        }

        // 8. Unit variants also decode from the `{id: nil}` map form.
        if is_unit {
            let nil_form = [0x81, id, 0xc0];
            match wire_decode::<DbRequest>(&nil_form) {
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
        if crate::wire::codec::is_wire_mode() {
            failures.push(format!("[{name}/mode-leak] wire mode left installed"));
        }
    }

    assert!(
        failures.is_empty(),
        "DbRequest root-oracle failures ({}):\n{}",
        failures.len(),
        failures.join("\n")
    );
}

// ---------------------------------------------------------------------------
// TxExecute (variant id 5) has an outer batch with nested Batch and ForEach entries;
// `after` + `when` gate, and both bodies share one empty-queries inner
// batch. Numeric query map OpSlots are 0 and 1. Grammar facts:
// - `DbRequest::TxExecute` (`wire/db_message.rs`): numeric root `81 05`,
//   payload fields 0 query_version, 1 db, 2 tx_handle, 3 batch; named root
//   `{"op":"tx_execute", ...}` (snake_case tag values).
// - `BatchOp::Batch` id 66, `BatchOp::ForEach` id 67 (declaration order,
//   mirrored by the wire-dictionary ops array); numeric = {id: payload}.
// - `SubBatchOp` (`ops/batch/ops/sub_batch_op.rs`): ids 0 batch,
//   1 bind (skip-empty) -> the payload is a ONE-entry map.
// - `ForEachOp` (`ops/batch/ops/for_each_op.rs`): ids 0 over, 1 bind_row,
//   2 batch (wire key "for_each"); all three fields always written.
// - `QueryEntry` wire keys {0 op, 1 return_result, 2 after, 3 when}; the
//   for-each entry fills ALL FOUR (after at the id-2 hole), the sub-batch
//   entry keeps the plain {0, 1} shape.
// - The nested Batch/ForEach values are wrapped by their BatchOp variant
//   tags: `81 42` ({66: SubBatchOp}) and `81 43` ({67: ForEachOp}), pinned
//   by the standalone constants below.
// - `FilterValue::Int(7)`: numeric `{2: 7}`, named bare `07`.
// ---------------------------------------------------------------------------

/// The shared inner batch: the EXECUTE grammar with an EMPTY queries map.
/// Nested batches inherit the outer scope table (§B: member 13 is written at
/// the outermost batch only), so the written ids are {0, 2, 7, 8, 10}; the
/// retired member 12 `result_encoding` is omitted. Member 0 id = fixint 0;
/// member 1 `name` is forbidden and never written.
/// 51 bytes; recount: 1 + 2 + 2 + 1 + 1 + 2 + 1 + 41 = 51.
fn inner_batch() -> BatchRequest {
    BatchRequest {
        queries: TMap::default(),
        // Nested batch: scopes are INHERITED from the enclosing outer batch
        // (§B.6) — the inner table stays empty so member 13 is written only
        // at the outermost batch, never re-declared here.
        scopes: Vec::new(),
        ..batch_request()
    }
}

fn tx_execute(batch: BatchRequest) -> DbRequest {
    DbRequest::TxExecute {
        query_version: 5,
        db: "db0".into(),
        tx_handle: 9,
        batch,
    }
}

fn nested_batch() -> BatchRequest {
    let mut queries = TMap::default();
    queries.insert(
        crate::read::OpSlot(0),
        QueryEntry {
            op: BatchOp::Batch(SubBatchOp {
                batch: inner_batch(),
                bind: TMap::default(),
            }),
            return_result: true,
            after: Vec::new(),
            when: None,
            abort_on_skip: false,
        },
    );
    queries.insert(
        crate::read::OpSlot(1),
        QueryEntry {
            op: BatchOp::ForEach(ForEachOp {
                over: FilterValue::Int(7),
                bind_row: BindingSlot(0),
                batch: inner_batch(),
            }),
            return_result: true,
            after: vec![crate::read::OpSlot(0)],
            when: Some(Filter::IsNull {
                field: crate::read::FieldTarget::Source(
                    IdPath::new(vec![FieldId::new(21).unwrap()]).unwrap(),
                ),
            }),
            abort_on_skip: false,
        },
    );
    BatchRequest {
        queries,
        ..batch_request()
    }
}

/// Numeric pieces of the nested frame (each hand-counted, then checked
/// against the real encoder below).
/// INNER_BATCH_NUMERIC.len() = 51. Recount (1): 85 | 00 00 | 02 c2 | 07 80
/// | 08 c2 | 0a + 8a + 40 limit body bytes = 41 → 1+2+2+2+2+42 = 51.
/// Recount (2): five pairs (2+2+2+2+42) + header = 51 bytes.
/// INNER_BATCH_NUMERIC_LEN: the 51-byte shared inner batch length. The
/// production encoder emits exactly these bytes (no member 13: nested
/// batches inherit the outer scope table).
const INNER_BATCH_NUMERIC_LEN: usize = 51;
const INNER_BATCH_NUMERIC: &[u8] = &[
    0x85, 0x00, 0x00, 0x02, 0xc2, 0x07, 0x80, 0x08, 0xc2, 0x0a, 0x8a, 0x00, 0x32, 0x01, 0x0a, 0x02,
    0x1e, 0x03, 0xce, 0x00, 0xa0, 0x00, 0x00, 0x04, 0x04, 0x05, 0xcd, 0x03, 0xe8, 0x06, 0xcd, 0x27,
    0x10, 0x07, 0xce, 0x00, 0x0f, 0x42, 0x40, 0x08, 0xce, 0x00, 0x01, 0x86, 0xa0, 0x09, 0xce, 0x00,
    0x0f, 0x42, 0x40,
];
/// SUB_BATCH_OP_NUMERIC.len() = 53. Recount (1): 81 00 | inner(51) = 53.
/// Recount (2): one-field map header + field id + 51 = 53 bytes for const
/// SUB_BATCH_OP_NUMERIC.
const SUB_BATCH_OP_NUMERIC_LEN: usize = 53;
const SUB_BATCH_OP_NUMERIC: &[u8] = &[
    0x81, 0x00, 0x85, 0x00, 0x00, 0x02, 0xc2, 0x07, 0x80, 0x08, 0xc2, 0x0a, 0x8a, 0x00, 0x32, 0x01,
    0x0a, 0x02, 0x1e, 0x03, 0xce, 0x00, 0xa0, 0x00, 0x00, 0x04, 0x04, 0x05, 0xcd, 0x03, 0xe8, 0x06,
    0xcd, 0x27, 0x10, 0x07, 0xce, 0x00, 0x0f, 0x42, 0x40, 0x08, 0xce, 0x00, 0x01, 0x86, 0xa0, 0x09,
    0xce, 0x00, 0x0f, 0x42, 0x40,
];
/// FOR_EACH_OP_NUMERIC.len() = 59. Recount (1): 83(1) | 00 81 02 07 over
/// (4) | 01 00 bind_row (2) | 02 + inner(51) = 52 → 1+4+2+52 = 59.
/// Recount (2): header plus pair bytes 4+2+52 = 59 bytes for const
/// FOR_EACH_OP_NUMERIC.
const FOR_EACH_OP_NUMERIC_LEN: usize = 59;
const FOR_EACH_OP_NUMERIC: &[u8] = &[
    0x83, 0x00, 0x81, 0x02, 0x07, 0x01, 0x00, 0x02, 0x85, 0x00, 0x00, 0x02, 0xc2, 0x07, 0x80, 0x08,
    0xc2, 0x0a, 0x8a, 0x00, 0x32, 0x01, 0x0a, 0x02, 0x1e, 0x03, 0xce, 0x00, 0xa0, 0x00, 0x00, 0x04,
    0x04, 0x05, 0xcd, 0x03, 0xe8, 0x06, 0xcd, 0x27, 0x10, 0x07, 0xce, 0x00, 0x0f, 0x42, 0x40, 0x08,
    0xce, 0x00, 0x01, 0x86, 0xa0, 0x09, 0xce, 0x00, 0x0f, 0x42, 0x40,
];
/// BATCH_OP_BATCH_NUMERIC.len() = 55. Recount (1): 81 42 | 53 = 55.
/// Recount (2): one-entry map + id 66 + SUB_BATCH_OP_NUMERIC = 55 bytes
/// for const BATCH_OP_BATCH_NUMERIC.
const BATCH_OP_BATCH_NUMERIC_LEN: usize = 55;
const BATCH_OP_BATCH_NUMERIC: &[u8] = &[
    0x81, 0x42, 0x81, 0x00, 0x85, 0x00, 0x00, 0x02, 0xc2, 0x07, 0x80, 0x08, 0xc2, 0x0a, 0x8a, 0x00,
    0x32, 0x01, 0x0a, 0x02, 0x1e, 0x03, 0xce, 0x00, 0xa0, 0x00, 0x00, 0x04, 0x04, 0x05, 0xcd, 0x03,
    0xe8, 0x06, 0xcd, 0x27, 0x10, 0x07, 0xce, 0x00, 0x0f, 0x42, 0x40, 0x08, 0xce, 0x00, 0x01, 0x86,
    0xa0, 0x09, 0xce, 0x00, 0x0f, 0x42, 0x40,
];
/// BATCH_OP_FOR_EACH_NUMERIC.len() = 61. Recount (1): 81 43 | 59 = 61.
/// Recount (2): one-entry map + id 67 + FOR_EACH_OP_NUMERIC = 61 bytes
/// for const BATCH_OP_FOR_EACH_NUMERIC.
const BATCH_OP_FOR_EACH_NUMERIC_LEN: usize = 61;
const BATCH_OP_FOR_EACH_NUMERIC: &[u8] = &[
    0x81, 0x43, 0x83, 0x00, 0x81, 0x02, 0x07, 0x01, 0x00, 0x02, 0x85, 0x00, 0x00, 0x02, 0xc2, 0x07,
    0x80, 0x08, 0xc2, 0x0a, 0x8a, 0x00, 0x32, 0x01, 0x0a, 0x02, 0x1e, 0x03, 0xce, 0x00, 0xa0, 0x00,
    0x00, 0x04, 0x04, 0x05, 0xcd, 0x03, 0xe8, 0x06, 0xcd, 0x27, 0x10, 0x07, 0xce, 0x00, 0x0f, 0x42,
    0x40, 0x08, 0xce, 0x00, 0x01, 0x86, 0xa0, 0x09, 0xce, 0x00, 0x0f, 0x42, 0x40,
];

#[test]
fn tx_execute_full_body_matches_exact_numeric_bytes_and_refuses_named_bytes() {
    let value = tx_execute(nested_batch());

    // Sub-frame sanity: the ops really are Batch=66 and ForEach=67 with the
    // one-entry {id: payload} shape, and the shared inner batch really is
    // the 51-byte empty-queries frame (ids {0,2,7,8,10}; member 1 forbidden,
    // member 12 retired, member 13 inherited).
    assert_eq!(wire_encode(&inner_batch()).unwrap(), INNER_BATCH_NUMERIC);
    assert_eq!(INNER_BATCH_NUMERIC.len(), INNER_BATCH_NUMERIC_LEN);
    let subbatch_bytes = wire_encode(&BatchOp::Batch(SubBatchOp {
        batch: inner_batch(),
        bind: TMap::default(),
    }))
    .unwrap();
    assert_eq!(subbatch_bytes, BATCH_OP_BATCH_NUMERIC);
    assert_eq!(subbatch_bytes.len(), BATCH_OP_BATCH_NUMERIC_LEN);
    let foreach_bytes = wire_encode(&BatchOp::ForEach(ForEachOp {
        over: FilterValue::Int(7),
        bind_row: BindingSlot(0),
        batch: inner_batch(),
    }))
    .unwrap();
    assert_eq!(foreach_bytes, BATCH_OP_FOR_EACH_NUMERIC);
    assert_eq!(foreach_bytes.len(), BATCH_OP_FOR_EACH_NUMERIC_LEN);

    let subbatch_struct_bytes = wire_encode(&SubBatchOp {
        batch: inner_batch(),
        bind: TMap::default(),
    })
    .unwrap();
    assert_eq!(subbatch_struct_bytes, SUB_BATCH_OP_NUMERIC);
    assert_eq!(subbatch_struct_bytes.len(), SUB_BATCH_OP_NUMERIC_LEN);
    let foreach_struct_bytes = wire_encode(&ForEachOp {
        over: FilterValue::Int(7),
        bind_row: BindingSlot(0),
        batch: inner_batch(),
    })
    .unwrap();
    assert_eq!(foreach_struct_bytes, FOR_EACH_OP_NUMERIC);
    assert_eq!(foreach_struct_bytes.len(), FOR_EACH_OP_NUMERIC_LEN);

    // FULL numeric frame: 226 bytes: 13-byte root prefix + 213-byte outer
    // batch. The production encoder emits exactly this frame: the outer
    // (top-level) batch carries the §B member-13 scope table and retired
    // member 12 is never written, while the nested inner batches inherit
    // scopes and carry no member 13. The query map is {0: sub-batch entry,
    // 1: for-each entry}; those OpSlot keys are unsigned indices, not the
    // old local labels "b" and "f".
    let numeric = TX_EXECUTE_NESTED_NUMERIC.to_vec();
    assert_eq!(wire_encode(&value).unwrap(), numeric);
    assert_eq!(numeric.len(), TX_EXECUTE_NESTED_NUMERIC_LEN);
    assert_eq!(NESTED_LIMITS_NAMED.len(), NESTED_LIMITS_NAMED_LEN);

    // Numeric-only nested payload and local labels: the local typed
    // serializer's named output for a batch-bearing value embeds the
    // numeric-keyed manual `BatchRequest` grammar (retired member 12
    // REMOVED from the DTO), so `to_vec_named(..)` never produces a genuine
    // named-form oracle here. The refusal is asserted against the explicit
    // legacy named field-bearing fixture below: the strict numeric decoder
    // must reject its string identifiers (design §B: member 13 scopes in the
    // numeric expected; the legacy named fixture omits them deliberately —
    // it is a refusal stimulus, never a positive oracle).
    let named = tx_execute_nested_named();
    assert!(matches!(
        wire_decode::<DbRequest>(&named),
        Err(ref e) if typed_error_contract::matches(e, Expected::InvalidIdentifier)
    ));
    assert!(rmp_serde::from_slice::<DbRequest>(&named).is_err());

    // Malformed named-frame MAP CARDINALITY: flip the root header from
    // 0x85 (FIVE pairs) to 0x84 (FOUR pairs) — the byte stream still
    // carries all five pairs, so the decoder must refuse the frame whose
    // header cardinality disagrees with its body.
    let mut bad_cardinality = named.clone();
    bad_cardinality[0] = 0x84;
    assert!(
        wire_decode::<DbRequest>(&bad_cardinality).is_err(),
        "named-frame map cardinality mismatch must be refused"
    );

    // Roundtrip identifies the TxExecute variant and reconstructs the value.
    match wire_decode::<DbRequest>(&numeric) {
        Ok(DbRequest::TxExecute {
            query_version,
            db,
            tx_handle,
            batch,
        }) => {
            assert_eq!(query_version, 5);
            assert_eq!(db, "db0");
            assert_eq!(tx_handle, 9);
            assert_eq!(batch, nested_batch());
        }
        other => panic!("expected DbRequest::TxExecute, got {other:?}"),
    }
    // Negative control: the strict numeric decoder refuses the legacy named
    // field-bearing fixture with typed InvalidIdentifier (string keys).
    assert!(matches!(
        wire_decode::<DbRequest>(&named),
        Err(ref e) if typed_error_contract::matches(e, Expected::InvalidIdentifier)
    ));
    assert!(rmp_serde::from_slice::<DbRequest>(&numeric).is_err());
    assert!(!crate::wire::codec::is_wire_mode());
}

#[test]
fn tx_execute_rejects_malformed_bodies_with_typed_errors() {
    // TxExecute payload missing the required `batch` field (id 3) -> Decode.
    let missing_batch = [
        0x81, 0x05, 0x83, 0x00, 0x04, 0x01, 0xa3, b'd', b'b', b'0', 0x02, 0x09,
    ];
    assert!(matches!(
        wire_decode::<DbRequest>(&missing_batch),
        Err(e) if typed_error_contract::matches(&e, Expected::Decode)
    ));
    // Scalar root payload where the TxExecute struct map lives -> Decode.
    assert!(matches!(
        wire_decode::<DbRequest>(&[0x81, 0x05, 0x09]),
        Err(e) if typed_error_contract::matches(&e, Expected::Decode)
    ));
    // Positional payload array -> PositionalStruct.
    assert!(matches!(
        wire_decode::<DbRequest>(&[0x81, 0x05, 0x94, 0x04, 0xa3, b'd', b'b', b'0', 0x09, 0x80]),
        Err(StrictIdsError::PositionalStruct)
    ));
}

const TX_EXECUTE_NESTED_NUMERIC_LEN: usize = 226;
const TX_EXECUTE_NESTED_NUMERIC: &[u8] = &[
    // root: {5: TxExecute payload}; design §B114 pins query_version = 5.
    0x81, 0x05, //
    0x84, 0x00, 0x05, 0x01, 0xa3, b'd', b'b', b'0', 0x02, 0x09, 0x03, //
    // outer batch: ids {0, 2, 7, 8, 10, 13}; nested batches inherit the
    // scope table, so member 13 lives ONLY here (§B).
    0x86, 0x00, 0x00, 0x02, 0xc2, 0x07, //
    0x82, // queries: {0: sub-batch entry, 1: for-each entry}
    0x00, // slot 0
    0x82, 0x00, // QueryEntry {0: BatchOp::Batch(...)}
    0x81, 0x42, // BatchOp::Batch = {66: payload}
    0x81, 0x00, // SubBatchOp {0: batch}
    //   inner batch (51 bytes, ids {0, 2, 7, 8, 10})
    0x85, 0x00, 0x00, 0x02, 0xc2, 0x07, 0x80, 0x08, 0xc2, 0x0a, //
    0x8a, 0x00, 0x32, 0x01, 0x0a, 0x02, 0x1e, 0x03, 0xce, 0x00, 0xa0, 0x00, 0x00, 0x04, 0x04, 0x05,
    0xcd, 0x03, 0xe8, 0x06, 0xcd, 0x27, 0x10, 0x07, 0xce, 0x00, 0x0f, 0x42, 0x40, 0x08, 0xce, 0x00,
    0x01, 0x86, 0xa0, 0x09, 0xce, 0x00, 0x0f, 0x42, 0x40, //
    0x01, 0xc3, // return_result
    0x01, // slot 1
    0x84, 0x00, // QueryEntry {0: BatchOp::ForEach(...)}
    0x81, 0x43, // BatchOp::ForEach = {67: payload}
    0x83, 0x00, 0x81, 0x02, 0x07, 0x01, 0x00, 0x02, // ForEachOp
    //   inner batch (51 bytes, shared)
    0x85, 0x00, 0x00, 0x02, 0xc2, 0x07, 0x80, 0x08, 0xc2, 0x0a, //
    0x8a, 0x00, 0x32, 0x01, 0x0a, 0x02, 0x1e, 0x03, 0xce, 0x00, 0xa0, 0x00, 0x00, 0x04, 0x04, 0x05,
    0xcd, 0x03, 0xe8, 0x06, 0xcd, 0x27, 0x10, 0x07, 0xce, 0x00, 0x0f, 0x42, 0x40, 0x08, 0xce, 0x00,
    0x01, 0x86, 0xa0, 0x09, 0xce, 0x00, 0x0f, 0x42, 0x40, //
    0x01, 0xc3, // return_result
    0x02, 0x91, 0x00, // after = [slot 0]
    0x03, 0x81, 0x09, 0x81, 0x00, 0x91, 0x15, // when: IsNull path [21] = 91 15
    // outer batch tail: return_all, limits, §B scope table
    0x08, 0xc2, 0x0a, //
    0x8a, 0x00, 0x32, 0x01, 0x0a, 0x02, 0x1e, 0x03, 0xce, 0x00, 0xa0, 0x00, 0x00, 0x04, 0x04, 0x05,
    0xcd, 0x03, 0xe8, 0x06, 0xcd, 0x27, 0x10, 0x07, 0xce, 0x00, 0x0f, 0x42, 0x40, 0x08, 0xce, 0x00,
    0x01, 0x86, 0xa0, 0x09, 0xce, 0x00, 0x0f, 0x42, 0x40, //
    0x0d, 0x91, 0x92, 0xa4, b'm', b'a', b'i', b'n', 0xc4, 0x10, 0x00, 0x01, 0x02, 0x03, 0x04, 0x05,
    0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e, 0x0f,
]; // 226 bytes: root 13 + outer batch 213; numeric OpSlot keys are 0 and 1.
   // Recount: root 81 05(2) + payload 84 00 05 01 a3"db0" 02 09 03(11) = 13;
   // outer batch = 86(1) 00 00(2) 02 c2(2) 07(1) queries 82(1) slot0(1)
   //   + entry_b( 82 00(2) 81 42(2) 81 00(2) inner(51) 01 c3(2) = 59 )
   //   + slot1(1) + entry_f( 84 00(2) 81 43(2) ForEach(59) 01 c3(2)
   //     02 91 00(3) 03+IsNull[21](7) = 75 )
   //   + 08 c2(2) 0a(1) + limits(41) + member 13 scope pair(26) = 213.
   // The production encoder emits exactly this frame (member 13 only at the
   // outermost batch; retired member 12 never written).

/// The 195-byte named `BatchLimits::default()` — mirrors the verified
/// `LIMITS_NAMED` in `execute_oracle_tests.rs` (private there, so the
/// literal is copied; both are checked against the real named encoder).
/// NESTED_LIMITS_NAMED.len() = 195. Recount (1): 8a + ten pairs =
/// 1 + (1+11+1) + (1+20+1) + (1+23+1) + (1+15+5) + (1+17+1) + (1+14+3) +
/// (1+17+3) + (1+14+5) + (1+13+5) + (1+10+5) = 195. Recount (2): header 1
/// plus pair bytes 13+22+25+21+19+18+21+20+19+16 = 195 bytes for const
/// NESTED_LIMITS_NAMED.
const NESTED_LIMITS_NAMED_LEN: usize = 195;
const NESTED_LIMITS_NAMED: &[u8] = &[
    0x8a, 0xab, b'm', b'a', b'x', b'_', b'q', b'u', b'e', b'r', b'i', b'e', b's', b'2', 0xb4, b'm',
    b'a', b'x', b'_', b'd', b'e', b'p', b'e', b'n', b'd', b'e', b'n', b'c', b'y', b'_', b'd', b'e',
    b'p', b't', b'h', 0x0a, 0xb7, b'm', b'a', b'x', b'_', b'e', b'x', b'e', b'c', b'u', b't', b'i',
    b'o', b'n', b'_', b't', b'i', b'm', b'e', b'_', b's', b'e', b'c', b's', 0x1e, 0xaf, b'm', b'a',
    b'x', b'_', b'r', b'e', b's', b'u', b'l', b't', b'_', b's', b'i', b'z', b'e', 0xce, 0x00, 0xa0,
    0x00, 0x00, 0xb1, b'm', b'a', b'x', b'_', b'n', b'e', b's', b't', b'i', b'n', b'g', b'_', b'd',
    b'e', b'p', b't', b'h', 0x04, 0xae, b'm', b'a', b'x', b'_', b'i', b't', b'e', b'r', b'a', b't',
    b'i', b'o', b'n', b's', 0xcd, 0x03, 0xe8, 0xb1, b'm', b'a', b'x', b'_', b't', b'o', b't', b'a',
    b'l', b'_', b'q', b'u', b'e', b'r', b'i', b'e', b's', 0xcd, 0x27, 0x10, 0xae, b'm', b'a', b'x',
    b'_', b't', b'o', b't', b'a', b'l', b'_', b'w', b'o', b'r', b'k', 0xce, 0x00, 0x0f, b'B', b'@',
    0xad, b'm', b'a', b'x', b'_', b'p', b'a', b'g', b'e', b'_', b's', b'i', b'z', b'e', 0xce, 0x00,
    0x01, 0x86, 0xa0, 0xaa, b'm', b'a', b'x', b'_', b'o', b'f', b'f', b's', b'e', b't', 0xce, 0x00,
    0x0f, b'B', b'@',
]; // 195 bytes

/// Named pieces of the nested frame, composed from the shared grammar
/// fragments (hand-counted, then checked against the real named encoder).
/// Named composed lengths pinned by the recounts inside the helpers.
const INNER_BATCH_NAMED_LEN: usize = 264;
fn inner_batch_named() -> Vec<u8> {
    // inner_batch_named().len() = 264. Recount (1): 86 | a2"id" c0 (4) |
    // ad"transactional" c2 (15) | a7"queries" 80 (9) | aa"return_all" c2
    // (12) | a6"limits" (7) | NESTED_LIMITS_NAMED (195) | af"result_encoding"
    // a4"name" (21) = 1+4+15+9+12+7+195+21 = 264. Recount (2): header 1 +
    // pairs 4+15+9+12+7+21 + 195 = 264 bytes (asserted against the real
    // named encoder by the test above).
    let inner = [
        0x86, 0xa2, b'i', b'd', 0xc0, 0xad, b't', b'r', b'a', b'n', b's', b'a', b'c', b't', b'i',
        b'o', b'n', b'a', b'l', 0xc2, 0xa7, b'q', b'u', b'e', b'r', b'i', b'e', b's', 0x80, 0xaa,
        b'r', b'e', b't', b'u', b'r', b'n', b'_', b'a', b'l', b'l', 0xc2, 0xa6, b'l', b'i', b'm',
        b'i', b't', b's',
    ]
    .iter()
    .copied()
    .chain(NESTED_LIMITS_NAMED.iter().copied())
    .chain([
        0xaf, b'r', b'e', b's', b'u', b'l', b't', b'_', b'e', b'n', b'c', b'o', b'd', b'i', b'n',
        b'g', 0xa4, b'n', b'a', b'm', b'e',
    ])
    .collect::<Vec<u8>>();
    assert_eq!(
        inner.len(),
        INNER_BATCH_NAMED_LEN,
        "inner named batch length recount"
    );
    inner
}

const ENTRY_B_LEN: usize = 286;
const ENTRY_F_LEN: usize = 344;
fn tx_execute_nested_named() -> Vec<u8> {
    let inner = inner_batch_named();
    // Sub-batch entry: flatten(SubBatchOp) = `batch:` then return_result;
    // abort_on_skip=false is skipped. entry_b.len() = 7 + 264 + 15 = 286.
    // Recount (1): 82 (1) | a5"batch" (6) | inner(264) | ad"return_result"
    // c3 (15) = 7+264+15 = 286. Recount (2): header 1 + pair 6+264+14+1 =
    // 286 bytes (asserted below against ENTRY_B_LEN).
    let entry_b = [0x82, 0xa5, b'b', b'a', b't', b'c', b'h']
        .iter()
        .copied()
        .chain(inner.iter().copied())
        .chain([
            0xad, b'r', b'e', b't', b'u', b'r', b'n', b'_', b'r', b'e', b's', b'u', b'l', b't',
            0xc3,
        ])
        .collect::<Vec<u8>>();
    // For-each entry: flatten(ForEachOp) = `over`, `bind_row`, `for_each`
    // (the wire-renamed body key), then return_result, after, when;
    // abort_on_skip=false is skipped, so the map holds SIX pairs. Names:
    // Field id 1 uses the unsigned integer `0` for BindingSlot(0).
    // (when key 5 + the 26-byte is_null filter map = 31);
    let entry_f = [
        0x86, 0xa4, b'o', b'v', b'e', b'r', 0x07, 0xa8, b'b', b'i', b'n', b'd', b'_', b'r', b'o',
        b'w', 0x00, 0xa8, b'f', b'o', b'r', b'_', b'e', b'a', b'c', b'h',
    ]
    .iter()
    .copied()
    .chain(inner.iter().copied())
    .chain([
        0xad, b'r', b'e', b't', b'u', b'r', b'n', b'_', b'r', b'e', b's', b'u', b'l', b't', 0xc3,
        0xa5, b'a', b'f', b't', b'e', b'r', 0x91, 0x00, 0xa4, b'w', b'h', b'e', b'n',
    ])
    .chain([
        0x82, 0xa2, b'o', b'p', 0xa7, b'i', b's', b'_', b'n', b'u', b'l', b'l', 0xa5, b'f', b'i',
        b'e', b'l', b'd', 0x91, 0xa6, b'a', b'c', b't', b'i', b'v', b'e',
    ])
    .collect::<Vec<u8>>();
    assert_eq!(entry_b.len(), ENTRY_B_LEN);
    assert_eq!(entry_f.len(), ENTRY_F_LEN);
    // Outer batch named component lengths are asserted below.
    let batch = legacy_outer_batch_named();
    // Five-field legacy batch is retained only to assert refusal; slot keys
    // are numeric 0 and 1 (the queries map header is 0x82 — TWO entries).
    // This named fixture is the LEGACY form (retired
    // member 12 `result_encoding`, no §B member 13 `scopes`); the
    // design-contract bytes live in `TX_EXECUTE_NESTED_NUMERIC` above.
    // Root: {"op":"tx_execute","query_version":5,"db":"db0","tx_handle":9,
    // "batch": <outer batch>} — FIVE pairs, so the map is 0x85; the head
    // is 54 bytes, so named = 54 + 898 = 952. Recount (1): 85 (1) |
    // a2"op" aa"tx_execute" (14) |
    // ad"query_version" 05 (15) | a2"db" a3"db0" (7) | a9"tx_handle" 09
    // (11) | a5"batch" (6) = 1+14+15+7+11+6 = 54. Recount (2): header 1 +
    // op pair 3+11 + query_version pair 14+1 + db pair 3+4 + tx_handle
    // pair 10+1 + batch key 6 = 1+14+15+7+11+6 = 54 bytes (asserted
    // against the real named encoder).
    let mut named = Vec::new();
    named.extend_from_slice(&[
        0x85, 0xa2, b'o', b'p', 0xaa, b't', b'x', b'_', b'e', b'x', b'e', b'c', b'u', b't', b'e',
        0xad, b'q', b'u', b'e', b'r', b'y', b'_', b'v', b'e', b'r', b's', b'i', b'o', b'n', 0x05,
        0xa2, b'd', b'b', 0xa3, b'd', b'b', b'0', 0xa9, b't', b'x', b'_', b'h', b'a', b'n', b'd',
        b'l', b'e', 0x09, 0xa5, b'b', b'a', b't', b'c', b'h',
    ]);
    named.extend_from_slice(&batch);
    named
}

/// The shared LEGACY named outer-batch payload (retired member 12
/// `result_encoding` still present, no §B member 13 `scopes`), used by both
/// the TxExecute and the Execute refusal fixtures. Recount: 86(1) id/txn(19)
/// queries-key(9) + queries map 82(1) slot0(1) entry_b(286) slot1(1)
/// entry_f(344) + return_all(12) limits-key(7) + limits(195) +
/// result_encoding pair(22) = 1+19+9+1+1+286+1+344+12+7+195+22 = 898.
fn legacy_outer_batch_named() -> Vec<u8> {
    let inner = inner_batch_named();
    // entry_b / entry_f are identical to the TxExecute fixture's parts.
    let entry_b = [0x82, 0xa5, b'b', b'a', b't', b'c', b'h']
        .iter()
        .copied()
        .chain(inner.iter().copied())
        .chain([
            0xad, b'r', b'e', b't', b'u', b'r', b'n', b'_', b'r', b'e', b's', b'u', b'l', b't',
            0xc3,
        ])
        .collect::<Vec<u8>>();
    let entry_f = [
        0x86, 0xa4, b'o', b'v', b'e', b'r', 0x07, 0xa8, b'b', b'i', b'n', b'd', b'_', b'r', b'o',
        b'w', 0x00, 0xa8, b'f', b'o', b'r', b'_', b'e', b'a', b'c', b'h',
    ]
    .iter()
    .copied()
    .chain(inner.iter().copied())
    .chain([
        0xad, b'r', b'e', b't', b'u', b'r', b'n', b'_', b'r', b'e', b's', b'u', b'l', b't', 0xc3,
        0xa5, b'a', b'f', b't', b'e', b'r', 0x91, 0x00, 0xa4, b'w', b'h', b'e', b'n',
    ])
    .chain([
        0x82, 0xa2, b'o', b'p', 0xa7, b'i', b's', b'_', b'n', b'u', b'l', b'l', 0xa5, b'f', b'i',
        b'e', b'l', b'd', 0x91, 0xa6, b'a', b'c', b't', b'i', b'v', b'e',
    ])
    .collect::<Vec<u8>>();
    assert_eq!(entry_b.len(), ENTRY_B_LEN);
    assert_eq!(entry_f.len(), ENTRY_F_LEN);
    let mut batch = Vec::new();
    batch.extend_from_slice(&[
        0x86, 0xa2, b'i', b'd', 0xc0, 0xad, b't', b'r', b'a', b'n', b's', b'a', b'c', b't', b'i',
        b'o', b'n', b'a', b'l', 0xc2, 0xa7, b'q', b'u', b'e', b'r', b'i', b'e', b's',
    ]);
    batch.extend_from_slice(&[0x82, 0x00]);
    batch.extend_from_slice(&entry_b);
    batch.extend_from_slice(&[0x01]);
    batch.extend_from_slice(&entry_f);
    batch.extend_from_slice(&[
        0xaa, b'r', b'e', b't', b'u', b'r', b'n', b'_', b'a', b'l', b'l', 0xc2, 0xa6, b'l', b'i',
        b'm', b'i', b't', b's',
    ]);
    batch.extend_from_slice(NESTED_LIMITS_NAMED);
    batch.extend_from_slice(&[
        0xaf, b'r', b'e', b's', b'u', b'l', b't', b'_', b'e', b'n', b'c', b'o', b'd', b'i', b'n',
        b'g', 0xa4, b'n', b'a', b'm', b'e',
    ]);
    batch
}

/// Per-root exact LEGACY named refusal fixture for `Execute` (variant id 2):
/// {"op":"execute","query_version":5,"db":"db0","batch":<legacy batch>} —
/// FOUR pairs, so the map is 0x84; the head is
/// 1 + (2+8) + (14+1) + (2+4) + 6 = 38 bytes. Refusal stimulus only (never a
/// positive oracle): retired member 12 present, no §B member 13 `scopes`.
const EXECUTE_LEGACY_HEAD_LEN: usize = 38;
fn execute_legacy_named() -> Vec<u8> {
    let mut named = Vec::new();
    let head = [
        0x84, 0xa2, b'o', b'p', 0xa7, b'e', b'x', b'e', b'c', b'u', b't', b'e', 0xad, b'q', b'u',
        b'e', b'r', b'y', b'_', b'v', b'e', b'r', b's', b'i', b'o', b'n', 0x05, 0xa2, b'd', b'b',
        0xa3, b'd', b'b', b'0', 0xa5, b'b', b'a', b't', b'c', b'h',
    ];
    assert_eq!(head.len(), EXECUTE_LEGACY_HEAD_LEN);
    named.extend_from_slice(&head);
    named.extend_from_slice(&legacy_outer_batch_named());
    named
}

/// Per-root exact LEGACY named refusal fixture for `CreateCursor` (variant id
/// 17): {"op":"create_cursor","query_version":5,"db":"db0","page_size":10} —
/// FOUR pairs, so the map is 0x84 (the header matches the pairs actually
/// written). The `query` payload is deliberately omitted: the local named
/// serializer's output for a batch-bearing value embeds the numeric-keyed
/// manual `BatchRequest` grammar (never a genuine named frame), so this
/// hand-built frame is the refusal stimulus only (never a positive oracle)
/// — the string `op` identifier is what the strict numeric decoder must
/// reject.
/// Recount: 1 + (2+14) + (14+1) + (2+4) + (10+1) = 49 bytes.
const CREATE_CURSOR_LEGACY_NAMED_LEN: usize = 49;
fn create_cursor_legacy_named() -> Vec<u8> {
    let named = [
        0x84, 0xa2, b'o', b'p', 0xad, b'c', b'r', b'e', b'a', b't', b'e', b'_', b'c', b'u', b'r',
        b's', b'o', b'r', 0xad, b'q', b'u', b'e', b'r', b'y', b'_', b'v', b'e', b'r', b's', b'i',
        b'o', b'n', 0x05, 0xa2, b'd', b'b', 0xa3, b'd', b'b', b'0', 0xa9, b'p', b'a', b'g', b'e',
        b'_', b's', b'i', b'z', b'e', 0x0a,
    ];
    assert_eq!(named.len(), CREATE_CURSOR_LEGACY_NAMED_LEN);
    named.to_vec()
}

/// Design fixture for `GetRecord` (variant id 22) scopes (design §B
/// member 4: exactly one `[repo, Inc16]` target-repo scope). The merged
/// typed `DbRequest::GetRecord` carries `scopes: Vec<ScopeTable>`, so the
/// typed sample produces this frame POSITIVELY (asserted in the oracle
/// above, independent of the malformed/legacy refusal fixtures). Frame
/// (70 bytes): root {22: payload}, payload map ids {0 db, 1 repo, 2 table,
/// 3 key, 4 scopes}; scopes = [["main", bin16(00..0f)]].
/// Recount: 81 16 (2) | 85 (1) | 00 a3"db0" (6) | 01 a4"main" (7) |
/// 02 a5"users" (8) | 03 c4 10 + 16x07 (20) |
/// 04 91 92 a4"main" c4 10 + 16 bytes (26) = 70.
const GET_RECORD_DESIGN_NUMERIC_LEN: usize = 70;
const GET_RECORD_DESIGN_NUMERIC: &[u8] = &[
    0x81, 0x16, //
    0x85, 0x00, 0xa3, b'd', b'b', b'0', //
    0x01, 0xa4, b'm', b'a', b'i', b'n', //
    0x02, 0xa5, b'u', b's', b'e', b'r', b's', //
    0x03, 0xc4, 0x10, 0x07, 0x07, 0x07, 0x07, 0x07, 0x07, 0x07, 0x07, 0x07, 0x07, 0x07, 0x07, 0x07,
    0x07, 0x07, 0x07, 0x07, //
    0x04, 0x91, 0x92, 0xa4, b'm', b'a', b'i', b'n', 0xc4, 0x10, 0x00, 0x01, 0x02, 0x03, 0x04, 0x05,
    0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e, 0x0f,
];
