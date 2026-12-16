//! `DbRequest` / `DbResponse` — the application-layer payload of
//! `RequestEnvelope.req` / `ResponseEnvelope.res` after the SCRAM
//! handshake completes.

use serde::{Deserialize, Serialize};

use crate::batch::options::deserialize_optional_field;
use crate::wire::codec::WireCodec;

use crate::admin::{ActivityPage, CancelOutcome, ShapeStatsPage};

use crate::batch::{
    BatchRequest, BatchResponse, IsolationLevel, TransactionInfo, VisibilityState, VisibilityWait,
};
use crate::durability::DurabilityOverride;
use crate::read::QueryRecord;
use crate::read::{QueryResult, ReadQuery};
use crate::wire::repl::{ReplRequest, ReplResponse};
use crate::wire::scalars::change_password_secrets::ChangePasswordSecrets;
use crate::wire::scalars::cursor_id::CursorId;
use crate::wire::token_admin::{ApiTokenChannels, ApiTokenMode, ApiTokenView};
use shamir_types::types::record_id::RecordId;

/// Current query-language version. Bumped when the on-the-wire
/// `BatchRequest` schema changes incompatibly. The server keeps a
/// hardcoded supported list (`SUPPORTED_QUERY_LANG_VERSIONS`) and
/// rejects unknown versions before invoking the DB layer.
///
/// v2: server now supports MessagePack id-keyed write/read pass-through.
/// Advertised to the client via `WireAuthOk.server_query_version` /
/// `WireResumeOkWire.server_query_version`; clients opt in only when
/// they see `server_query_version >= 2`.
/// v3: committed outcomes require explicit visibility metadata and opt-in.
/// v4: request options are typed (`durability: buffered|synced` enum, NEW
/// `index_visibility: sync|async` replacing the old
/// `durability: "async_index"` string, `isolation` strict enum); unknown
/// request-tree keys are rejected, except compatibility-preserved
/// shared storage/response types and open user-data maps; v3 and older are
/// rejected by the server.
pub const CURRENT_QUERY_LANG_VERSION: u32 = 4;

fn deserialize_tx_isolation<'de, D>(deserializer: D) -> Result<Option<IsolationLevel>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    deserialize_optional_field(deserializer, "isolation")
}
fn default_query_version() -> u32 {
    // Missing version is legacy, never an implicit opt-in to v3.
    0
}

/// Application-layer DB request (msgpack-encoded payload of
/// `RequestEnvelope.req`).
///
/// `ChangePasswordVerify`'s secret material lives in
/// [`ChangePasswordSecrets`], whose manual `Debug` redacts every byte
/// field — so the derived `Debug` here is safe for logging on every
/// variant.
#[derive(Debug, Clone, WireCodec)]
#[serde(remote = "Self", tag = "op", rename_all = "snake_case")]
#[wire_codec(crate = "crate")]
#[allow(clippy::large_enum_variant)] // dispatch enum: rarely on the stack; mirrors BatchOp::Read(ReadQuery)
pub enum DbRequest {
    /// Health check — no DB lookup, no version negotiation.
    Ping,
    /// Read-only settlement observation; positions belong to this repository.
    WaitForVisibility {
        #[serde(default = "default_query_version")]
        query_version: u32,
        db: String,
        repo: String,
        version: u64,
        visibility_wait: VisibilityWait,
    },
    /// Execute a [`BatchRequest`] against the named database. The batch
    /// payload is forwarded verbatim to `ShamirDb::execute`; the full
    /// [`BatchResponse`] (records, stats, pagination, plan, transaction
    /// info) is returned to the client.
    Execute {
        /// Query-language version. Omission is legacy version 0.
        #[serde(default = "default_query_version")]
        query_version: u32,
        /// Target database name.
        db: String,
        /// Batch payload — see [`crate::batch::BatchRequest`].
        batch: BatchRequest,
    },
    /// Create a SCRAM-authenticatable user (the kind that can log in
    /// over the wire). Distinct from `BatchOp::CreateUser` (DB-level
    /// user for table permissions). Server runs Argon2id with its
    /// configured KDF defaults and writes the record to the durable
    /// user directory. Requires superuser session AND an HMAC
    /// confirmation tag (same "did-you-mean-it" mechanism as
    /// `SetSuperuser` and destructive `BatchOp`s, task #604 — gated
    /// inline in `create_scram_user`'s handler since this is a
    /// top-level `DbRequest`, not a `BatchOp`).
    CreateScramUser {
        /// Username (will be NFC + UsernameCaseMapped normalised on
        /// the server write path).
        name: String,
        /// Plaintext password. Hashed server-side; the server wraps the
        /// revealed cleartext in `Zeroizing<Vec<u8>>` before deriving keys
        /// so it is zeroized on drop. Wire-level the value is still a
        /// plain string (`SecretString`'s `Serialize`/`Deserialize` are a
        /// transparent pass-through — the on-the-wire shape is unchanged),
        /// but the deserialized field itself is now `SecretString` so it
        /// can no longer leak through `Debug`/logging before the
        /// server-side `Zeroizing` wrap happens.
        password: crate::auth::SecretString,
        /// Roles to grant. Other strings are opaque to the protocol
        /// (RBAC is app-defined). NOTE (task #557): the literal
        /// `"superuser"` string is RESERVED at the directory write boundary
        /// — supplying it here surfaces a `query`-class error from the
        /// server. Use [`DbRequest::SetSuperuser`] to grant admin powers.
        #[serde(default)]
        roles: Vec<String>,
        /// Hex-encoded HMAC-SHA256 tag over the canonical form — always
        /// required (unconditional, symmetric with `SetSuperuser`'s gate;
        /// task #604).
        hmac: Option<String>,
    },

    // --- Phase B: interactive (multi-call) transactions ---
    /// Open an interactive transaction scoped to a single `repo`. The server
    /// mints an opaque `tx_handle`, opens an MVCC snapshot, and parks the
    /// live transaction bound to this session. Subsequent `TxExecute`s run
    /// against it until `TxCommit`/`TxRollback`. Cross-repo transactions stay
    /// out of scope (one repo per handle).
    TxBegin {
        /// Query-language version. Omission is legacy version 0.
        #[serde(default = "default_query_version")]
        query_version: u32,
        /// Target database name.
        db: String,
        /// The single repo the transaction is scoped to.
        repo: String,
        /// Isolation level (typed enum, v4) — same vocabulary as
        /// [`crate::batch::BatchRequest::isolation`].
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "deserialize_tx_isolation"
        )]
        isolation: Option<IsolationLevel>,
    },
    /// Run a batch inside an already-open interactive transaction. The tx is
    /// NOT committed — state accumulates in the parked transaction. The
    /// batch's `transactional` flag is ignored here (the handle already
    /// establishes tx mode).
    TxExecute {
        /// Query-language version. Omission is legacy version 0.
        #[serde(default = "default_query_version")]
        query_version: u32,
        /// Target database name (must match the handle's pinned db).
        db: String,
        /// The handle minted by [`DbRequest::TxBegin`].
        tx_handle: u64,
        /// Batch payload — see [`crate::batch::BatchRequest`].
        batch: BatchRequest,
    },
    /// Commit an open interactive transaction (runs the full commit
    /// pipeline). The reply carries the [`TransactionInfo`].
    TxCommit {
        /// Explicit v3 opt-in; omission is rejected as a legacy request.
        #[serde(default = "default_query_version")]
        query_version: u32,
        /// Commit acknowledgement override (contract only in VIS-1).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        visibility_wait: Option<VisibilityWait>,
        /// Target database name.
        db: String,
        /// The handle to commit.
        tx_handle: u64,
    },
    /// Roll back (abort) an open interactive transaction. Drops the parked
    /// transaction — RAII rollback, no storage side effects.
    TxRollback {
        /// Target database name.
        db: String,
        /// The handle to roll back.
        tx_handle: u64,
    },
    /// Privileged replication request (leader-facing). Carries the
    /// independently-versioned replication sub-protocol (REPLICATION §5,
    /// PR5) — keeps the client `DbRequest` surface flat while letting
    /// replication evolve without bumping the query-language version.
    /// R0: only `Hello` + `Pull` (§5.3).
    Repl(ReplRequest),

    /// Step 1 of `changePassword` (spec §12.5): the caller's own session
    /// requests a fresh server-side challenge (`server_nonce_cp`) bound to
    /// its own `session_id`. No permission gate beyond "you hold a valid
    /// session" — the caller can only ever change their own password
    /// (proven by the SCRAM proof-of-old-password in
    /// [`DbRequest::ChangePasswordVerify`]), so there is nothing extra to
    /// authorize here.
    ChangePasswordChallenge {
        /// Client-supplied per-request CSPRNG nonce (anti-replay).
        #[serde(with = "serde_bytes")]
        client_nonce_cp: Vec<u8>,
    },
    /// Step 2 of `changePassword` (spec §12.5): submit the SCRAM proof
    /// recovered from the OLD password plus the NEW credential material
    /// (already derived client-side — the server only verifies the old
    /// proof and persists the new material verbatim). On success the
    /// server persists the new credentials, bumps
    /// `tickets_invalid_before_ns`, and kills every other live session for
    /// this user (spec §12.5.3).
    ChangePasswordVerify(ChangePasswordSecrets),

    /// Grant or revoke superuser status on an existing SCRAM-directory
    /// account. Requires an already-superuser session AND an HMAC
    /// confirmation tag (same "did-you-mean-it" mechanism as destructive
    /// BatchOps, tasks #542/#551/#554 — see `check_destructive_hmacs`'s
    /// doc comment for the pattern this mirrors; this op is gated inline
    /// in its own handler rather than through that BatchOp-shaped
    /// function, since `SetSuperuser` is a top-level `DbRequest`, not a
    /// `BatchOp` inside a batch).
    ///
    /// NOT a `BatchOp` because `BatchOp`s dispatch through `shamir-db`'s
    /// engine, which has no handle to `shamir-server`'s real
    /// `FjallUserDirectory` (that bridge is task #559's `UserAdminPort`,
    /// not yet built). Mirrors `CreateScramUser`'s top-level shape.
    SetSuperuser {
        /// Target username.
        user: String,
        /// `true` to grant, `false` to revoke.
        on: bool,
        /// Hex-encoded HMAC-SHA256 tag over the canonical form — always
        /// required (unconditional, unlike `CreateFunctionOp`'s
        /// `security`/`secret_grants` fields).
        hmac: Option<String>,
    },

    /// Grant or revoke replication API access on an existing SCRAM-directory
    /// account (task #621 — mirrors SetSuperuser's shape/gate exactly, no
    /// last-remaining guard). Requires an already-superuser session AND an
    /// HMAC confirmation tag.
    SetReplicator {
        /// Target username.
        user: String,
        /// `true` to grant, `false` to revoke.
        on: bool,
        /// Hex-encoded HMAC-SHA256 tag over the canonical form — always
        /// required (unconditional, mirrors `SetSuperuser`'s gate).
        hmac: Option<String>,
    },

    /// Create a scoped API token for the caller or an authorized user.
    CreateApiToken {
        /// Human-readable label for the token.
        label: String,
        /// Optional lifetime in seconds; absence selects the configured default.
        #[serde(default)]
        ttl_secs: Option<u64>,
        /// Scope mode (`read_only` or `read_write`).
        mode: Option<ApiTokenMode>,
        /// Allowed channels (`rest`, `ws`, or `both`).
        channels: Option<ApiTokenChannels>,
        /// Optional database allowlist; `None` permits all accessible databases.
        databases: Option<Vec<String>>,
        /// Optional target username, as resolved by the server directory.
        for_user: Option<String>,
        /// Optional confirmation HMAC.
        hmac: Option<String>,
    },
    /// List API tokens for the caller or an authorized user.
    ListApiTokens {
        /// Optional target username, as resolved by the server directory.
        for_user: Option<String>,
        /// Optional confirmation HMAC.
        hmac: Option<String>,
    },
    /// Revoke an API token identified by base64url-encoded 16-byte ID.
    RevokeApiToken {
        /// Token ID encoded as base64url.
        id: String,
        /// Optional confirmation HMAC.
        hmac: Option<String>,
    },
    /// Revoke all API tokens for the caller or a specified user.
    RevokeUserTokens {
        /// Optional target username, resolved by the directory.
        user: Option<String>,
        /// Optional confirmation HMAC.
        hmac: Option<String>,
    },

    // --- FG-5a: server-side result cursors (wire protocol only; the
    // engine/session state that actually backs these lands in FG-5b — see
    // `docs/guide-docs/client-server-protocol-spec/CURSORS.md`) ---
    /// Open a server-side cursor over a read query and return its first
    /// page. The server mints an opaque [`CursorId`] and parks cursor state
    /// (an MVCC as_of snapshot + scan position) bound to the session —
    /// FG-5b. `page_size` bounds how many records come back per page
    /// (this call's page AND every subsequent `FetchNext`'s default,
    /// though `FetchNext` may request a different size per call).
    CreateCursor {
        /// Query-language version. Omission is legacy version 0.
        #[serde(default = "default_query_version")]
        query_version: u32,
        /// Target database name.
        db: String,
        /// The read query the cursor scans — same [`ReadQuery`] shape a
        /// batch `Read` op uses.
        query: ReadQuery,
        /// Maximum records returned per page (this call's page, and the
        /// default for subsequent `FetchNext` calls that omit an override).
        page_size: u32,
    },
    /// Fetch the next page from an already-open cursor.
    ///
    /// `page_size` may differ from the value used at `CreateCursor` time or
    /// any prior `FetchNext` — client-controlled per-call backpressure.
    FetchNext {
        /// The cursor minted by [`DbRequest::CreateCursor`].
        cursor_id: CursorId,
        /// `Some(n)` requests `n` records for THIS page (client-controlled
        /// per-call backpressure, same as before). `None` (an omitted field
        /// on the wire — msgpack's normal "missing key" semantics for an
        /// `Option`) falls back to the cursor's stored `CreateCursor`-time
        /// default (`Cursor::default_page_size`).
        #[serde(default)]
        page_size: Option<u32>,
    },
    /// Explicitly close (cancel) an open cursor, releasing its server-side
    /// state early (idle-timeout eviction is the implicit counterpart,
    /// FG-5b).
    ///
    /// Idempotent: canceling an already-closed or unknown cursor id is NOT
    /// an error — the server replies with
    /// [`DbResponse::CursorClosed`] either way.
    CancelCursor {
        /// The cursor to close.
        cursor_id: CursorId,
    },
    /// Poll the status of a DDL operation by its operation ID.
    ///
    /// Returns the current `DdlOpStatus` for the given `op_id`, or `None`
    /// if the operation is unknown (GC'd, never existed, or a pre-RFC op).
    /// This is the mechanism that allows a client to learn whether a
    /// crashed-and-recovered DDL op actually completed.
    GetDdlOpStatus {
        /// Target database name.
        db: String,
        /// Target repository name.
        repo: String,
        /// Target table name (the table on which the DDL op ran).
        table: String,
        /// The operation ID to query (from `QueryResult::op_id`).
        op_id: String,
    },

    /// Read-only operator status observation (admin-shell PR3, P1).
    ///
    /// Carries no parameters: the reply ([`DbResponse::Status`])
    /// describes the whole server. The observed format epoch and stamp
    /// outcome were captured BY THE LAUNCHER AT BOOT via the on-disk
    /// stamp `inspect` while the boot lock was held — never re-read
    /// from disk at request time. Requires a superuser-class session;
    /// a token session never reaches it (the token perimeter denies
    /// it with `token_request_denied`).
    Status,

    /// Typed exact-key point read (admin-shell PR3, P2). NOT a
    /// `BatchOp`: no cursor is created and no cursor path is engaged.
    /// The server applies `Database` `Read` THEN `Table` `Read` ACLs
    /// (ancestor check before any lookup), the same repository
    /// quarantine as the batch path, a typed-key size cap and the
    /// existing result-size / in-flight response controls. `key` is a
    /// `RecordId` (fixed 16-byte msgpack `bin` on the wire); a
    /// malformed key or a missing record is a typed refusal, not a
    /// panic and not a scan. Replies [`DbResponse::Record`].
    GetRecord {
        /// Target database name.
        db: String,
        /// Target repository name.
        repo: String,
        /// Target table name.
        table: String,
        /// Exact record key (base58-decoded 16-byte id, fixed
        /// 16-byte msgpack `bin` on the wire — see the
        /// `record_id_wire` codec module below).
        #[serde(with = "record_id_wire")]
        key: RecordId,
    },
}

/// Fixed 16-byte msgpack `bin` codec for [`RecordId`] on the wire.
///
/// Deliberately does NOT use `RecordId`'s own `Deserialize`: that impl
/// binds `&[u8]` (borrowed), which fails when the msgpack decoder
/// buffers content. Instead it uses `serde_bytes::ByteArray<16>`, whose
/// visitor accepts both borrowed bytes and owned `byte_buf` (and whose
/// `visit_seq` path is bounded by the fixed size — no unbounded
/// allocation). Serialization emits the 16 bytes as msgpack `bin`;
/// deserialization requires EXACTLY 16 bytes and is a typed decode
/// error otherwise.
///
/// Private on purpose: the `serde(with = "record_id_wire")` attribute
/// resolves the path inside this module, so no external caller can ever
/// need it (admin-shell PR3 review: minimal visibility).
mod record_id_wire {
    use super::RecordId;
    use serde_bytes::{Deserialize, Serialize};

    /// Serialize the id as msgpack `bin` (16 bytes).
    pub(super) fn serialize<S: serde::Serializer>(id: &RecordId, s: S) -> Result<S::Ok, S::Error> {
        serde_bytes::ByteArray::new(id.0).serialize(s)
    }

    /// Deserialize from msgpack `bin`, requiring EXACTLY 16 bytes.
    pub(super) fn deserialize<'de, D: serde::Deserializer<'de>>(
        d: D,
    ) -> Result<RecordId, D::Error> {
        let arr = serde_bytes::ByteArray::<16>::deserialize(d)?;
        Ok(RecordId(arr.into_array()))
    }
}

/// Application-layer DB response.
///
/// WireCodec is implemented BY HAND below (not derived): the derived
/// numeric codec wraps struct-variant payloads in an extra one-entry map
/// (`{14: {…}}` around the fields), while FK1 §A.15 pins `Error` to the
/// flat external form `{14: <WireFault>}` (e.g. internal Fault code 10 =
/// `81 0e 81 00 0a`). Every non-`Error` arm below is byte-for-byte the
/// shape the derive generated, and named mode delegates to a private
/// `serde(remote)` mirror identical to the derive's hidden remote enum.
#[derive(Debug, Clone)]
pub enum DbResponse {
    /// Reply to [`DbRequest::Ping`].
    Pong,
    /// Settlement through a position, not evidence an unknown write committed.
    VisibilityObserved {
        version: u64,
        visibility: VisibilityState,
    },
    /// Structured read-wait failure; no older snapshot was substituted.
    AsOfVisibilityTimeout {
        fault: Box<crate::wire::WireFault>,
        requested: u64,
        visible_through: u64,
        blocking_version: u64,
    },
    /// Successful batch execution.
    Batch {
        /// Full [`BatchResponse`] — no fields dropped.
        response: BatchResponse,
    },
    /// Successful [`DbRequest::CreateScramUser`].
    UserCreated {
        /// Echoed user name (post-normalisation).
        name: String,
        /// Stable 16-byte user_id assigned by the directory.
        #[serde(with = "serde_bytes")]
        user_id: Vec<u8>,
    },
    /// Successful [`DbRequest::SetSuperuser`] — the target's superuser flag
    /// is now `on`.
    SuperuserSet {
        /// Echoed target username.
        user: String,
        /// Echoed requested state (`true` = granted, `false` = revoked).
        on: bool,
    },
    /// Successful [`DbRequest::SetReplicator`] — the target's replicator
    /// flag is now `on`.
    ReplicatorSet {
        /// Echoed target username.
        user: String,
        /// Echoed requested state (`true` = granted, `false` = revoked).
        on: bool,
    },
    /// Successful API-token creation; secret appears only in this response.
    ApiTokenCreated(crate::auth::token_admin::CreatedApiToken),
    /// API-token listing response, containing public metadata rows only.
    ApiTokensListed {
        /// Public API-token metadata rows.
        tokens: Vec<ApiTokenView>,
    },
    /// Confirmation that one token was revoked.
    ApiTokenRevoked,
    /// Number of tokens revoked for the selected user.
    ApiUserTokensRevoked {
        /// Number of tokens revoked.
        count: u64,
    },
    /// Successful [`crate::batch::BatchOp::ListActivity`] — one bounded page
    /// of the operator activity view (R4b step 1). Rows carry ids, actor,
    /// db, op-kind names, timing and state only; never credentials or
    /// literals (D3).
    ActivityPage {
        /// The rendered rows plus the opaque continuation token, if more
        /// remain.
        page: ActivityPage,
    },
    /// Successful [`crate::batch::BatchOp::ListShapeStats`] — one bounded page
    /// of per-shape execution statistics for one repository (R4b step 4).
    /// Carries canonical shape hashes and counters only; never literals,
    /// field names, table names or credentials.
    ShapeStatsPage {
        /// The deterministically ordered rows plus the `(other)` fold totals.
        page: ShapeStatsPage,
    },
    /// Successful [`crate::batch::BatchOp::ResetShapeStats`] — the repository's
    /// local shape registry (including the `(other)` fold row) is now empty
    /// (R4b step 4). Carries no rows and no counters; never literals, field
    /// names, table names or credentials.
    ShapeStatsReset,

    /// DB-layer failure (permission, planner, query, lock-timeout, …).
    /// Not a protocol error; the wire frame is a normal `ResponseEnvelope`.
    Error {
        /// Stable numeric fault code and optional scoped context.
        fault: Box<crate::wire::WireFault>,
    },

    // --- Phase B: interactive (multi-call) transactions ---
    /// Reply to [`DbRequest::TxBegin`] — the minted handle + the snapshot
    /// version the transaction reads at.
    TxOpened {
        /// Opaque handle for subsequent `TxExecute`/`TxCommit`/`TxRollback`.
        tx_handle: u64,
        /// MVCC version the transaction's snapshot reads at.
        snapshot_version: u64,
        /// Effective isolation (`"snapshot"` | `"serializable"`).
        isolation: String,
    },
    /// Reply to [`DbRequest::TxExecute`] — the same [`BatchResponse`] a non-tx
    /// `Execute` returns, except `BatchResponse.transaction` stays `None`
    /// (the tx is still open; there is no per-call commit outcome yet).
    TxBatch {
        /// Full [`BatchResponse`] for this call.
        response: BatchResponse,
    },
    /// Reply to [`DbRequest::TxCommit`] — the commit outcome, produced at
    /// COMMIT time rather than per batch.
    TxCommitted {
        /// Committed-or-aborted transaction info.
        transaction: TransactionInfo,
    },
    /// Reply to [`DbRequest::TxRollback`].
    TxRolledBack {
        /// The handle that was rolled back.
        tx_handle: u64,
    },
    /// Privileged replication reply (mirrors [`DbRequest::Repl`]). The
    /// nested [`ReplResponse`] carries `leader_epoch` on every variant for
    /// VR-style fencing (§5.2).
    Repl(ReplResponse),

    /// Reply to [`DbRequest::ChangePasswordChallenge`] — the server-issued
    /// challenge view (spec §12.5 `challenge_cp`).
    ChangePasswordChallenge {
        /// Fresh CSPRNG nonce issued by the server for this challenge.
        #[serde(with = "serde_bytes")]
        server_nonce_cp: Vec<u8>,
        /// User's current salt (echoed for client convenience).
        #[serde(with = "serde_bytes")]
        salt: Vec<u8>,
        /// User's current KDF memory cost (KB) — `proof_old` uses these.
        kdf_memory_kb: u32,
        /// User's current KDF time cost (passes).
        kdf_time: u32,
        /// User's current KDF parallelism.
        kdf_parallelism: u32,
        /// User's current Argon2 algorithm version byte.
        kdf_argon2_version: u8,
    },
    /// Successful reply to [`DbRequest::ChangePasswordVerify`]. No payload
    /// beyond ok — the client already knows its own new credentials.
    ChangePasswordOk,

    // --- FG-5a: server-side result cursors (wire protocol only — see
    // `docs/guide-docs/client-server-protocol-spec/CURSORS.md`) ---
    /// Reply to both [`DbRequest::CreateCursor`] (first page) and
    /// [`DbRequest::FetchNext`] (subsequent pages).
    CursorPage {
        /// The cursor this page belongs to (echoed on `CreateCursor`, the
        /// same id the caller supplied on `FetchNext`).
        cursor_id: CursorId,
        /// This page's records/stats — reuses the existing [`QueryResult`]
        /// shape, so a cursor page looks exactly like a regular read result.
        page: Box<QueryResult>,
        /// `true` if more pages remain (a further `FetchNext` will return
        /// at least one more record); `false` when this page was the last
        /// and the server has already released the cursor.
        has_more: bool,
    },
    /// Reply to [`DbRequest::CancelCursor`] — also the (idempotent) reply
    /// when the target cursor was already closed or never existed.
    CursorClosed {
        /// The cursor id that is now (or already was) closed.
        cursor_id: CursorId,
    },
    /// Reply to [`DbRequest::GetDdlOpStatus`].
    ///
    /// Returns the full operation status if found, `None` if the operation
    /// is unknown (GC'd, never existed, or a pre-RFC op that had no op_id).
    DdlOpStatus {
        /// The operation's full status, or `None` if unknown.
        status: Option<crate::read::DdlOpStatus>,
    },
    /// Reply to [`crate::batch::BatchOp::CancelRequest`].
    CancelOutcome {
        /// The cancellation attempt's result, not the target batch's reply.
        outcome: CancelOutcome,
    },
    /// Reply to [`DbRequest::Status`] — the operator state snapshot
    /// ([`OperatorStatus`]).
    Status {
        /// The observed server state.
        status: OperatorStatus,
    },
    /// Reply to [`DbRequest::GetRecord`] — the one record the exact
    /// key resolved to (the same shape a batch read returns). A
    /// missing record is a typed `DbResponse::Error` with code
    /// `not_found`, never an empty success.
    Record {
        /// The record at the requested key.
        record: QueryRecord,
    },
}

// --- FW-3 (FK1 §A.15): hand-written WireCodec for `DbResponse`. ---
//
// Named mode uses a private `serde(remote)` mirror identical to the one
// `shamir-wire-derive` generated (tag = "kind", snake_case), so the
// named form is unchanged. Numeric mode replicates the derived external
// enum form for every non-`Error` variant and encodes `Error` flat:
// `{14: <WireFault>}` (no inner payload map). All helper types below are
// private; no visibility, dependency, or `#[allow]` changes.

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(remote = "DbResponse", tag = "kind", rename_all = "snake_case")]
enum __WireCodecRemoteDbResponse {
    Pong,
    VisibilityObserved {
        version: u64,
        visibility: VisibilityState,
    },
    AsOfVisibilityTimeout {
        fault: Box<crate::wire::WireFault>,
        requested: u64,
        visible_through: u64,
        blocking_version: u64,
    },
    Batch {
        response: BatchResponse,
    },
    UserCreated {
        name: String,
        #[serde(with = "serde_bytes")]
        user_id: Vec<u8>,
    },
    SuperuserSet {
        user: String,
        on: bool,
    },
    ReplicatorSet {
        user: String,
        on: bool,
    },
    ApiTokenCreated(crate::auth::token_admin::CreatedApiToken),
    ApiTokensListed {
        tokens: Vec<ApiTokenView>,
    },
    ApiTokenRevoked,
    ApiUserTokensRevoked {
        count: u64,
    },
    ActivityPage {
        page: ActivityPage,
    },
    ShapeStatsPage {
        page: ShapeStatsPage,
    },
    ShapeStatsReset,
    Error {
        fault: Box<crate::wire::WireFault>,
    },
    TxOpened {
        tx_handle: u64,
        snapshot_version: u64,
        isolation: String,
    },
    TxBatch {
        response: BatchResponse,
    },
    TxCommitted {
        transaction: TransactionInfo,
    },
    TxRolledBack {
        tx_handle: u64,
    },
    Repl(ReplResponse),
    ChangePasswordChallenge {
        #[serde(with = "serde_bytes")]
        server_nonce_cp: Vec<u8>,
        #[serde(with = "serde_bytes")]
        salt: Vec<u8>,
        kdf_memory_kb: u32,
        kdf_time: u32,
        kdf_parallelism: u32,
        kdf_argon2_version: u8,
    },
    ChangePasswordOk,
    CursorPage {
        cursor_id: CursorId,
        page: Box<QueryResult>,
        has_more: bool,
    },
    CursorClosed {
        cursor_id: CursorId,
    },
    DdlOpStatus {
        status: Option<crate::read::DdlOpStatus>,
    },
    CancelOutcome {
        outcome: CancelOutcome,
    },
    Status {
        status: OperatorStatus,
    },
    Record {
        record: QueryRecord,
    },
}

#[derive(serde::Serialize)]
struct __WireCodecDbResponseVisibilityObservedRef<'__wire_codec> {
    version: &'__wire_codec u64,
    visibility: &'__wire_codec VisibilityState,
}
#[derive(serde::Deserialize)]
struct __WireCodecDbResponseVisibilityObservedPayload {
    version: u64,
    visibility: VisibilityState,
}
#[derive(serde::Serialize)]
struct __WireCodecDbResponseAsOfVisibilityTimeoutRef<'__wire_codec> {
    fault: &'__wire_codec Box<crate::wire::WireFault>,
    requested: &'__wire_codec u64,
    visible_through: &'__wire_codec u64,
    blocking_version: &'__wire_codec u64,
}
#[derive(serde::Deserialize)]
struct __WireCodecDbResponseAsOfVisibilityTimeoutPayload {
    fault: Box<crate::wire::WireFault>,
    requested: u64,
    visible_through: u64,
    blocking_version: u64,
}
#[derive(serde::Serialize)]
struct __WireCodecDbResponseBatchRef<'__wire_codec> {
    response: &'__wire_codec BatchResponse,
}
#[derive(serde::Deserialize)]
struct __WireCodecDbResponseBatchPayload {
    response: BatchResponse,
}
#[derive(serde::Serialize)]
struct __WireCodecDbResponseUserCreatedRef<'__wire_codec> {
    #[serde(with = "serde_bytes")]
    user_id: &'__wire_codec Vec<u8>,
    name: &'__wire_codec String,
}
#[derive(serde::Deserialize)]
struct __WireCodecDbResponseUserCreatedPayload {
    #[serde(with = "serde_bytes")]
    user_id: Vec<u8>,
    name: String,
}
#[derive(serde::Serialize)]
struct __WireCodecDbResponseSuperuserSetRef<'__wire_codec> {
    user: &'__wire_codec String,
    on: &'__wire_codec bool,
}
#[derive(serde::Deserialize)]
struct __WireCodecDbResponseSuperuserSetPayload {
    user: String,
    on: bool,
}
#[derive(serde::Serialize)]
struct __WireCodecDbResponseReplicatorSetRef<'__wire_codec> {
    user: &'__wire_codec String,
    on: &'__wire_codec bool,
}
#[derive(serde::Deserialize)]
struct __WireCodecDbResponseReplicatorSetPayload {
    user: String,
    on: bool,
}
#[derive(serde::Serialize)]
struct __WireCodecDbResponseApiTokensListedRef<'__wire_codec> {
    tokens: &'__wire_codec Vec<ApiTokenView>,
}
#[derive(serde::Deserialize)]
struct __WireCodecDbResponseApiTokensListedPayload {
    tokens: Vec<ApiTokenView>,
}
#[derive(serde::Serialize)]
struct __WireCodecDbResponseApiUserTokensRevokedRef<'__wire_codec> {
    count: &'__wire_codec u64,
}
#[derive(serde::Deserialize)]
struct __WireCodecDbResponseApiUserTokensRevokedPayload {
    count: u64,
}
#[derive(serde::Serialize)]
struct __WireCodecDbResponseActivityPageRef<'__wire_codec> {
    page: &'__wire_codec ActivityPage,
}
#[derive(serde::Deserialize)]
struct __WireCodecDbResponseActivityPagePayload {
    page: ActivityPage,
}
#[derive(serde::Serialize)]
struct __WireCodecDbResponseShapeStatsPageRef<'__wire_codec> {
    page: &'__wire_codec ShapeStatsPage,
}
#[derive(serde::Deserialize)]
struct __WireCodecDbResponseShapeStatsPagePayload {
    page: ShapeStatsPage,
}
#[derive(serde::Serialize)]
struct __WireCodecDbResponseTxOpenedRef<'__wire_codec> {
    tx_handle: &'__wire_codec u64,
    snapshot_version: &'__wire_codec u64,
    isolation: &'__wire_codec String,
}
#[derive(serde::Deserialize)]
struct __WireCodecDbResponseTxOpenedPayload {
    tx_handle: u64,
    snapshot_version: u64,
    isolation: String,
}
#[derive(serde::Serialize)]
struct __WireCodecDbResponseTxBatchRef<'__wire_codec> {
    response: &'__wire_codec BatchResponse,
}
#[derive(serde::Deserialize)]
struct __WireCodecDbResponseTxBatchPayload {
    response: BatchResponse,
}
#[derive(serde::Serialize)]
struct __WireCodecDbResponseTxCommittedRef<'__wire_codec> {
    transaction: &'__wire_codec TransactionInfo,
}
#[derive(serde::Deserialize)]
struct __WireCodecDbResponseTxCommittedPayload {
    transaction: TransactionInfo,
}
#[derive(serde::Serialize)]
struct __WireCodecDbResponseTxRolledBackRef<'__wire_codec> {
    tx_handle: &'__wire_codec u64,
}
#[derive(serde::Deserialize)]
struct __WireCodecDbResponseTxRolledBackPayload {
    tx_handle: u64,
}
#[derive(serde::Serialize)]
struct __WireCodecDbResponseChangePasswordChallengeRef<'__wire_codec> {
    #[serde(with = "serde_bytes")]
    server_nonce_cp: &'__wire_codec Vec<u8>,
    #[serde(with = "serde_bytes")]
    salt: &'__wire_codec Vec<u8>,
    kdf_memory_kb: &'__wire_codec u32,
    kdf_time: &'__wire_codec u32,
    kdf_parallelism: &'__wire_codec u32,
    kdf_argon2_version: &'__wire_codec u8,
}
#[derive(serde::Deserialize)]
struct __WireCodecDbResponseChangePasswordChallengePayload {
    #[serde(with = "serde_bytes")]
    server_nonce_cp: Vec<u8>,
    #[serde(with = "serde_bytes")]
    salt: Vec<u8>,
    kdf_memory_kb: u32,
    kdf_time: u32,
    kdf_parallelism: u32,
    kdf_argon2_version: u8,
}
#[derive(serde::Serialize)]
struct __WireCodecDbResponseCursorPageRef<'__wire_codec> {
    cursor_id: &'__wire_codec CursorId,
    page: &'__wire_codec Box<QueryResult>,
    has_more: &'__wire_codec bool,
}
#[derive(serde::Deserialize)]
struct __WireCodecDbResponseCursorPagePayload {
    cursor_id: CursorId,
    page: Box<QueryResult>,
    has_more: bool,
}
#[derive(serde::Serialize)]
struct __WireCodecDbResponseCursorClosedRef<'__wire_codec> {
    cursor_id: &'__wire_codec CursorId,
}
#[derive(serde::Deserialize)]
struct __WireCodecDbResponseCursorClosedPayload {
    cursor_id: CursorId,
}
#[derive(serde::Serialize)]
struct __WireCodecDbResponseDdlOpStatusRef<'__wire_codec> {
    status: &'__wire_codec Option<crate::read::DdlOpStatus>,
}
#[derive(serde::Deserialize)]
struct __WireCodecDbResponseDdlOpStatusPayload {
    status: Option<crate::read::DdlOpStatus>,
}
#[derive(serde::Serialize)]
struct __WireCodecDbResponseCancelOutcomeRef<'__wire_codec> {
    outcome: &'__wire_codec CancelOutcome,
}
#[derive(serde::Deserialize)]
struct __WireCodecDbResponseCancelOutcomePayload {
    outcome: CancelOutcome,
}
#[derive(serde::Serialize)]
struct __WireCodecDbResponseStatusRef<'__wire_codec> {
    status: &'__wire_codec OperatorStatus,
}
#[derive(serde::Deserialize)]
struct __WireCodecDbResponseStatusPayload {
    status: OperatorStatus,
}
#[derive(serde::Serialize)]
struct __WireCodecDbResponseRecordRef<'__wire_codec> {
    record: &'__wire_codec QueryRecord,
}
#[derive(serde::Deserialize)]
struct __WireCodecDbResponseRecordPayload {
    record: QueryRecord,
}

impl serde::Serialize for DbResponse {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if !crate::wire::codec::is_wire_mode() {
            return __WireCodecRemoteDbResponse::serialize(self, serializer);
        }
        use serde::ser::SerializeMap as _;
        match self {
            Self::Pong => serializer.serialize_u64(0),
            Self::VisibilityObserved { version, visibility } => {
                let payload = __WireCodecDbResponseVisibilityObservedRef { version, visibility };
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&1u64, &payload)?;
                map.end()
            }
            Self::AsOfVisibilityTimeout { fault, requested, visible_through, blocking_version } => {
                let payload = __WireCodecDbResponseAsOfVisibilityTimeoutRef {
                    fault,
                    requested,
                    visible_through,
                    blocking_version,
                };
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&2u64, &payload)?;
                map.end()
            }
            Self::Batch { response } => {
                let payload = __WireCodecDbResponseBatchRef { response };
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&3u64, &payload)?;
                map.end()
            }
            Self::UserCreated { name, user_id } => {
                let payload = __WireCodecDbResponseUserCreatedRef { name, user_id };
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&4u64, &payload)?;
                map.end()
            }
            Self::SuperuserSet { user, on } => {
                let payload = __WireCodecDbResponseSuperuserSetRef { user, on };
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&5u64, &payload)?;
                map.end()
            }
            Self::ReplicatorSet { user, on } => {
                let payload = __WireCodecDbResponseReplicatorSetRef { user, on };
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&6u64, &payload)?;
                map.end()
            }
            Self::ApiTokenCreated(value) => {
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&7u64, value)?;
                map.end()
            }
            Self::ApiTokensListed { tokens } => {
                let payload = __WireCodecDbResponseApiTokensListedRef { tokens };
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&8u64, &payload)?;
                map.end()
            }
            Self::ApiTokenRevoked => serializer.serialize_u64(9),
            Self::ApiUserTokensRevoked { count } => {
                let payload = __WireCodecDbResponseApiUserTokensRevokedRef { count };
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&10u64, &payload)?;
                map.end()
            }
            Self::ActivityPage { page } => {
                let payload = __WireCodecDbResponseActivityPageRef { page };
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&11u64, &payload)?;
                map.end()
            }
            Self::ShapeStatsPage { page } => {
                let payload = __WireCodecDbResponseShapeStatsPageRef { page };
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&12u64, &payload)?;
                map.end()
            }
            Self::ShapeStatsReset => serializer.serialize_u64(13),
            // FW-3 (FK1 §A.15): flat external form — `{14: <WireFault>}` —
            // not the derived `{14: {fault: <WireFault>}}` wrapper.
            Self::Error { fault } => {
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&14u64, fault)?;
                map.end()
            }
            Self::TxOpened { tx_handle, snapshot_version, isolation } => {
                let payload =
                    __WireCodecDbResponseTxOpenedRef { tx_handle, snapshot_version, isolation };
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&15u64, &payload)?;
                map.end()
            }
            Self::TxBatch { response } => {
                let payload = __WireCodecDbResponseTxBatchRef { response };
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&16u64, &payload)?;
                map.end()
            }
            Self::TxCommitted { transaction } => {
                let payload = __WireCodecDbResponseTxCommittedRef { transaction };
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&17u64, &payload)?;
                map.end()
            }
            Self::TxRolledBack { tx_handle } => {
                let payload = __WireCodecDbResponseTxRolledBackRef { tx_handle };
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&18u64, &payload)?;
                map.end()
            }
            Self::Repl(value) => {
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&19u64, value)?;
                map.end()
            }
            Self::ChangePasswordChallenge {
                server_nonce_cp,
                salt,
                kdf_memory_kb,
                kdf_time,
                kdf_parallelism,
                kdf_argon2_version,
            } => {
                let payload = __WireCodecDbResponseChangePasswordChallengeRef {
                    server_nonce_cp,
                    salt,
                    kdf_memory_kb,
                    kdf_time,
                    kdf_parallelism,
                    kdf_argon2_version,
                };
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&20u64, &payload)?;
                map.end()
            }
            Self::ChangePasswordOk => serializer.serialize_u64(21),
            Self::CursorPage { cursor_id, page, has_more } => {
                let payload = __WireCodecDbResponseCursorPageRef { cursor_id, page, has_more };
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&22u64, &payload)?;
                map.end()
            }
            Self::CursorClosed { cursor_id } => {
                let payload = __WireCodecDbResponseCursorClosedRef { cursor_id };
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&23u64, &payload)?;
                map.end()
            }
            Self::DdlOpStatus { status } => {
                let payload = __WireCodecDbResponseDdlOpStatusRef { status };
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&24u64, &payload)?;
                map.end()
            }
            Self::CancelOutcome { outcome } => {
                let payload = __WireCodecDbResponseCancelOutcomeRef { outcome };
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&25u64, &payload)?;
                map.end()
            }
            Self::Status { status } => {
                let payload = __WireCodecDbResponseStatusRef { status };
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&26u64, &payload)?;
                map.end()
            }
            Self::Record { record } => {
                let payload = __WireCodecDbResponseRecordRef { record };
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&27u64, &payload)?;
                map.end()
            }
        }
    }
}

impl<'de> serde::Deserialize<'de> for DbResponse {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        if !crate::wire::codec::is_wire_mode() {
            return __WireCodecRemoteDbResponse::deserialize(deserializer);
        }
        struct Id(u64);
        impl<'de> serde::Deserialize<'de> for Id {
            fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                struct V;
                impl<'de> serde::de::Visitor<'de> for V {
                    type Value = Id;
                    fn expecting(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
                        f.write_str("unsigned enum identifier")
                    }
                    fn visit_u8<E: serde::de::Error>(self, id: u8) -> Result<Id, E> {
                        Ok(Id(u64::from(id)))
                    }
                    fn visit_u16<E: serde::de::Error>(self, id: u16) -> Result<Id, E> {
                        Ok(Id(u64::from(id)))
                    }
                    fn visit_u32<E: serde::de::Error>(self, id: u32) -> Result<Id, E> {
                        Ok(Id(u64::from(id)))
                    }
                    fn visit_u64<E: serde::de::Error>(self, id: u64) -> Result<Id, E> {
                        Ok(Id(id))
                    }
                }
                serde::Deserializer::deserialize_identifier(d, V)
            }
        }
        struct V;
        impl<'de> serde::de::Visitor<'de> for V {
            type Value = DbResponse;
            fn expecting(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
                f.write_str("unsigned enum id or one-entry map")
            }
            fn visit_u8<E: serde::de::Error>(self, id: u8) -> Result<Self::Value, E> {
                self.visit_u64(u64::from(id))
            }
            fn visit_u16<E: serde::de::Error>(self, id: u16) -> Result<Self::Value, E> {
                self.visit_u64(u64::from(id))
            }
            fn visit_u32<E: serde::de::Error>(self, id: u32) -> Result<Self::Value, E> {
                self.visit_u64(u64::from(id))
            }
            fn visit_u64<E: serde::de::Error>(self, id: u64) -> Result<Self::Value, E> {
                match id {
                    0 => Ok(DbResponse::Pong),
                    9 => Ok(DbResponse::ApiTokenRevoked),
                    13 => Ok(DbResponse::ShapeStatsReset),
                    21 => Ok(DbResponse::ChangePasswordOk),
                    1 | 2 | 3 | 4 | 5 | 6 | 7 | 8 | 10 | 11 | 12 | 14 | 15 | 16 | 17 | 18 | 19
                    | 20 | 22 | 23 | 24 | 25 | 26 | 27 => Err(serde::de::Error::custom(
                        crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE,
                    )),
                    _ => Err(serde::de::Error::custom(
                        crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_IDENTIFIER,
                    )),
                }
            }
            fn visit_i8<E: serde::de::Error>(self, _: i8) -> Result<Self::Value, E> {
                Err(serde::de::Error::custom(
                    crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_IDENTIFIER,
                ))
            }
            fn visit_i16<E: serde::de::Error>(self, _: i16) -> Result<Self::Value, E> {
                Err(serde::de::Error::custom(
                    crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_IDENTIFIER,
                ))
            }
            fn visit_i32<E: serde::de::Error>(self, _: i32) -> Result<Self::Value, E> {
                Err(serde::de::Error::custom(
                    crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_IDENTIFIER,
                ))
            }
            fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<Self::Value, E> {
                Err(serde::de::Error::custom(
                    crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_IDENTIFIER,
                ))
            }
            fn visit_i128<E: serde::de::Error>(self, _: i128) -> Result<Self::Value, E> {
                Err(serde::de::Error::custom(
                    crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_IDENTIFIER,
                ))
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<Self::Value, A::Error> {
                let id = map
                    .next_key::<Id>()?
                    .ok_or_else(|| {
                        serde::de::Error::custom(
                            crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE,
                        )
                    })?
                    .0;
                let value = match id {
                    0 => map.next_value::<()>().map(|()| DbResponse::Pong),
                    1 => map
                        .next_value::<__WireCodecDbResponseVisibilityObservedPayload>()
                        .map(|payload| DbResponse::VisibilityObserved {
                            version: payload.version,
                            visibility: payload.visibility,
                        }),
                    2 => map
                        .next_value::<__WireCodecDbResponseAsOfVisibilityTimeoutPayload>()
                        .map(|payload| DbResponse::AsOfVisibilityTimeout {
                            fault: payload.fault,
                            requested: payload.requested,
                            visible_through: payload.visible_through,
                            blocking_version: payload.blocking_version,
                        }),
                    3 => map
                        .next_value::<__WireCodecDbResponseBatchPayload>()
                        .map(|payload| DbResponse::Batch { response: payload.response }),
                    4 => map
                        .next_value::<__WireCodecDbResponseUserCreatedPayload>()
                        .map(|payload| DbResponse::UserCreated {
                            name: payload.name,
                            user_id: payload.user_id,
                        }),
                    5 => map
                        .next_value::<__WireCodecDbResponseSuperuserSetPayload>()
                        .map(|payload| DbResponse::SuperuserSet {
                            user: payload.user,
                            on: payload.on,
                        }),
                    6 => map
                        .next_value::<__WireCodecDbResponseReplicatorSetPayload>()
                        .map(|payload| DbResponse::ReplicatorSet {
                            user: payload.user,
                            on: payload.on,
                        }),
                    7 => map
                        .next_value::<crate::auth::token_admin::CreatedApiToken>()
                        .map(DbResponse::ApiTokenCreated),
                    8 => map
                        .next_value::<__WireCodecDbResponseApiTokensListedPayload>()
                        .map(|payload| DbResponse::ApiTokensListed { tokens: payload.tokens }),
                    9 => map.next_value::<()>().map(|()| DbResponse::ApiTokenRevoked),
                    10 => map
                        .next_value::<__WireCodecDbResponseApiUserTokensRevokedPayload>()
                        .map(|payload| DbResponse::ApiUserTokensRevoked { count: payload.count }),
                    11 => map
                        .next_value::<__WireCodecDbResponseActivityPagePayload>()
                        .map(|payload| DbResponse::ActivityPage { page: payload.page }),
                    12 => map
                        .next_value::<__WireCodecDbResponseShapeStatsPagePayload>()
                        .map(|payload| DbResponse::ShapeStatsPage { page: payload.page }),
                    13 => map.next_value::<()>().map(|()| DbResponse::ShapeStatsReset),
                    // FW-3 (FK1 §A.15): decode ONLY the flat external form
                    // `{14: <WireFault>}` — the derived inner payload map
                    // shape is rejected as an invalid identifier.
                    14 => map
                        .next_value::<Box<crate::wire::WireFault>>()
                        .map(|fault| DbResponse::Error { fault }),
                    15 => map
                        .next_value::<__WireCodecDbResponseTxOpenedPayload>()
                        .map(|payload| DbResponse::TxOpened {
                            tx_handle: payload.tx_handle,
                            snapshot_version: payload.snapshot_version,
                            isolation: payload.isolation,
                        }),
                    16 => map
                        .next_value::<__WireCodecDbResponseTxBatchPayload>()
                        .map(|payload| DbResponse::TxBatch { response: payload.response }),
                    17 => map
                        .next_value::<__WireCodecDbResponseTxCommittedPayload>()
                        .map(|payload| DbResponse::TxCommitted {
                            transaction: payload.transaction,
                        }),
                    18 => map
                        .next_value::<__WireCodecDbResponseTxRolledBackPayload>()
                        .map(|payload| DbResponse::TxRolledBack { tx_handle: payload.tx_handle }),
                    19 => map
                        .next_value::<ReplResponse>()
                        .map(DbResponse::Repl),
                    20 => map
                        .next_value::<__WireCodecDbResponseChangePasswordChallengePayload>()
                        .map(|payload| DbResponse::ChangePasswordChallenge {
                            server_nonce_cp: payload.server_nonce_cp,
                            salt: payload.salt,
                            kdf_memory_kb: payload.kdf_memory_kb,
                            kdf_time: payload.kdf_time,
                            kdf_parallelism: payload.kdf_parallelism,
                            kdf_argon2_version: payload.kdf_argon2_version,
                        }),
                    21 => map.next_value::<()>().map(|()| DbResponse::ChangePasswordOk),
                    22 => map
                        .next_value::<__WireCodecDbResponseCursorPagePayload>()
                        .map(|payload| DbResponse::CursorPage {
                            cursor_id: payload.cursor_id,
                            page: payload.page,
                            has_more: payload.has_more,
                        }),
                    23 => map
                        .next_value::<__WireCodecDbResponseCursorClosedPayload>()
                        .map(|payload| DbResponse::CursorClosed { cursor_id: payload.cursor_id }),
                    24 => map
                        .next_value::<__WireCodecDbResponseDdlOpStatusPayload>()
                        .map(|payload| DbResponse::DdlOpStatus { status: payload.status }),
                    25 => map
                        .next_value::<__WireCodecDbResponseCancelOutcomePayload>()
                        .map(|payload| DbResponse::CancelOutcome { outcome: payload.outcome }),
                    26 => map
                        .next_value::<__WireCodecDbResponseStatusPayload>()
                        .map(|payload| DbResponse::Status { status: payload.status }),
                    27 => map
                        .next_value::<__WireCodecDbResponseRecordPayload>()
                        .map(|payload| DbResponse::Record { record: payload.record }),
                    _ => Err(serde::de::Error::custom(
                        crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_IDENTIFIER,
                    )),
                }?;
                if map.next_key::<serde::de::IgnoredAny>()?.is_some() {
                    return Err(serde::de::Error::custom(
                        crate::wire::codec::external_enum::EXTERNAL_ENUM_MULTIPLE_ENTRIES,
                    ));
                }
                Ok(value)
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(self, _: A) -> Result<Self::Value, A::Error> {
                Err(serde::de::Error::custom(
                    crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE,
                ))
            }
            fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<Self::Value, E> {
                Err(serde::de::Error::custom(
                    crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE,
                ))
            }
            fn visit_f32<E: serde::de::Error>(self, _: f32) -> Result<Self::Value, E> {
                Err(serde::de::Error::custom(
                    crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE,
                ))
            }
            fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<Self::Value, E> {
                Err(serde::de::Error::custom(
                    crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE,
                ))
            }
            fn visit_char<E: serde::de::Error>(self, _: char) -> Result<Self::Value, E> {
                Err(serde::de::Error::custom(
                    crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE,
                ))
            }
            fn visit_str<E: serde::de::Error>(self, _: &str) -> Result<Self::Value, E> {
                Err(serde::de::Error::custom(
                    crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE,
                ))
            }
            fn visit_borrowed_str<E: serde::de::Error>(self, _: &'de str) -> Result<Self::Value, E> {
                Err(serde::de::Error::custom(
                    crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE,
                ))
            }
            fn visit_string<E: serde::de::Error>(self, _: String) -> Result<Self::Value, E> {
                Err(serde::de::Error::custom(
                    crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE,
                ))
            }
            fn visit_bytes<E: serde::de::Error>(self, _: &[u8]) -> Result<Self::Value, E> {
                Err(serde::de::Error::custom(
                    crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE,
                ))
            }
            fn visit_borrowed_bytes<E: serde::de::Error>(self, _: &'de [u8]) -> Result<Self::Value, E> {
                Err(serde::de::Error::custom(
                    crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE,
                ))
            }
            fn visit_byte_buf<E: serde::de::Error>(self, _: Vec<u8>) -> Result<Self::Value, E> {
                Err(serde::de::Error::custom(
                    crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE,
                ))
            }
            fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Err(serde::de::Error::custom(
                    crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE,
                ))
            }
            fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Err(serde::de::Error::custom(
                    crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE,
                ))
            }
        }
        serde::Deserializer::deserialize_any(deserializer, V)
    }
}


/// Boot-time format-stamp observation, mirrored from the
/// replication owner's `StampOutcome` (six variants, names kept in
/// sync by hand — the owner's enum is not re-exported across the
/// layer boundary). Captured BY THE LAUNCHER AT BOOT via the on-disk
/// stamp `inspect` while the boot lock was held; NOT the bare
/// getter's outcome-only value and NOT a process constant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StatusStampOutcome {
    /// Stamp written into an empty directory.
    Created,
    /// Stampless data adopted at the base epoch.
    Adopted,
    /// Valid stamp, current epoch, nothing rewritten.
    Unchanged,
    /// `last_opened_by` rewritten (binary version changed).
    VersionUpdated,
    /// Inspect on a stampless directory.
    InspectedStampless,
    /// Inspect on an older-epoch directory.
    InspectedOlder,
}

/// Replication role, derived from the node's configured mode at
/// launch. `Follower` means this node follows a leader; `Unknown`
/// covers any configuration the launcher could not map (including
/// replication disabled).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StatusRole {
    /// This node follows a leader.
    Follower,
    /// Role could not be determined (no configured mode / unknown
    /// configuration).
    Unknown,
}

/// One replication observation from the exported snapshot.
///
/// `gap_versions_merged` is a MERGED, NON-AUTHORITATIVE aggregate:
/// the exporter cannot distinguish per-source gaps, and no
/// timestamp plumbing exists, so `age` is ALWAYS `None` (`unknown`)
/// — consumers must never present it as lag against a specific
/// leader. `receipt_age_ns` is the age of the last durable
/// observation receipt when one is available — a durable write
/// observation, not necessarily a pull.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct StatusReplication {
    /// Database name.
    pub db: String,
    /// Repository name.
    pub repo: String,
    /// Merged non-authoritative gap aggregate per repository (see
    /// the type docs for the caveat).
    pub gap_versions_merged: u64,
    /// Always `None` (`unknown`): no timestamp plumbing exists.
    pub age: Option<u64>,
    /// Nanoseconds since the last durable observation receipt, when
    /// available. This is the receipt age of a durable observation, not
    /// necessarily the age of a pull.
    pub receipt_age_ns: Option<u64>,
}

/// WAL watermark / pending / commit telemetry for one repository,
/// with the semantics of `durability_export.rs`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct StatusWal {
    /// `true` when the WAL backend is the in-memory backend.
    pub backend_mem: bool,
    /// Current WAL watermark.
    pub watermark_w: u64,
    /// Highest version recoverable from the WAL after a crash.
    pub recoverable_through: u64,
    /// Span between the current watermark and the highest version
    /// recoverable from the WAL (`watermark_w - recoverable_through`) —
    /// a bound, NOT the actual number of unflushed records.
    pub pending_versions: u64,
    /// First pending version, when any exist.
    pub first_pending_version: Option<u64>,
    /// Age in nanoseconds of the first pending version, when known.
    pub first_pending_age_ns: Option<u64>,
    /// Number of `sync_now` calls.
    pub sync_now_calls: u64,
    /// Number of sync rounds run.
    pub sync_rounds: u64,
    /// Number of syncs coalesced away.
    pub sync_coalesced: u64,
    /// Number of sync errors.
    pub sync_errors: u64,
    /// Total sync duration in nanoseconds.
    pub sync_duration_ns: u64,
}

/// Effective vs stored durability for one repository.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct StatusRepository {
    /// Database name.
    pub db: String,
    /// Repository name.
    pub repo: String,
    /// The durability override actually in force.
    pub effective: DurabilityOverride,
    /// The override as stored (may differ from `effective`); `None`
    /// when nothing is stored.
    pub stored: Option<DurabilityOverride>,
    /// WAL telemetry for this repository.
    pub wal: StatusWal,
}

/// Operator state snapshot ([`DbResponse::Status`]). Built from the
/// launcher's boot capture (server version, on-disk format epoch, boot
/// stamp outcome, configured node id, configured role), the replication
/// owner's process-global observations, each open repository's live
/// durability / WAL telemetry, and ONE stored durability-override
/// catalogue read of the RUNNING system store — that catalogue read
/// happens at REQUEST time, so `status` (and `version show`, which reads
/// the same snapshot) can fail with a typed code when it fails; only the
/// boot stamp is never reread.
///
/// The reply is capped like the batch path: the encoded `DbResponse` is
/// measured once and refused whole with `result_too_large` when it
/// exceeds the server's result-size limit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct OperatorStatus {
    /// Server binary version string.
    pub server_version: String,
    /// On-disk format epoch observed by the launcher at boot.
    pub format_epoch: u64,
    /// Boot-time stamp outcome observed by the launcher at boot.
    pub stamp_outcome: StatusStampOutcome,
    /// Monotonic uptime in milliseconds.
    pub uptime_ms: u64,
    /// Replication role from the node's configured mode at launch.
    pub role: StatusRole,
    /// Stable node id, when one is configured.
    pub node_id: Option<String>,
    /// Per-repository replication observations (merged, non-
    /// authoritative — see [`StatusReplication`]).
    pub replication: Vec<StatusReplication>,
    /// Per-repository durability / WAL state.
    pub repositories: Vec<StatusRepository>,
}

/// Stable codes used by [`DbResponse::Error`].
pub mod error_code {
    /// The target batch stopped cooperatively after a cancellation request.
    pub const CANCELLED: &str = "cancelled";
}
