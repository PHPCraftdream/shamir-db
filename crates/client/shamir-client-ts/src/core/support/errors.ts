/**
 * Typed DB error surface for the TS client.
 *
 * The server sends a rich error-code vocabulary in `DbResponse::Error { code,
 * message }` (see `crates/query/shamir-query-types/src/wire/db_message.rs` and the
 * `shamir-server` `db_handler`). Historically the TS ws-client collapsed this
 * into a single interpolated `Error` string, forcing callers to regex the
 * message to tell a retryable failure (timeout / lock / tx-conflict) from a
 * fatal one (validation / permission). {@link ShamirDbError} preserves the
 * typed `code` and a `retryable` classification so callers branch on
 * properties, not string matching.
 *
 * PLATFORM-AGNOSTIC.
 */

/**
 * Numeric WireFault contract (FK1 §15): the server error reply carries ONLY
 * the numeric fault code (0..=84) — the design forbids free text on the wire
 * (`wire/scalars/wire_fault.rs` has no `message` member). The SDK renders
 * readable prose LOCALLY from this single code -> text table; no consumer
 * may rely on server-provided error text.
 */
export const FAULT_CODE_TEXT: Readonly<Record<string, string>> = Object.freeze({
  invalid_request: 'Invalid request',
  unknown_field_id: 'Unknown field id',
  dictionary_mismatch: 'Dictionary mismatch',
  access_denied: 'Access denied',
  interner_quota_exceeded: 'Interner quota exceeded',
  bad_slot: 'Bad slot',
  validation: 'Validation failed',
  unique_violation: 'Unique violation',
  fk_violation: 'Foreign key violation',
  unsupported_operation: 'Unsupported operation',
  internal: 'Internal error',
  conflicting_binding: 'Conflicting binding',
  missing_binding: 'Missing binding',
  ambiguous_output: 'Ambiguous output',
  wal_durability: 'WAL durability failure',
  tx_conflict: 'Transaction conflict',
  version_conflict: 'Version conflict',
  wal_requires_reopen: 'WAL requires reopen',
  wal_outcome_unknown: 'WAL outcome unknown',
  wal_retention_exceeded: 'WAL retention limit exceeded',
  commit_admission_refused: 'Commit admission refused',
  cancelled: 'Cancelled',
  table_migrating: 'Table is migrating',
  call_in_tx_not_supported: 'Call inside a transaction is not supported',
  unbound_param: 'Unbound parameter',
  tx_expired: 'Transaction expired',
  skip_aborted: 'Skipped op aborted',
  as_of_future_version: 'As-of version is in the future',
  as_of_reopen_required: 'As-of read requires reopen',
  visibility_future_version: 'Visibility version is in the future',
  visibility_wait_invalid: 'Invalid visibility wait',
  write_committed_visibility_pending: 'Write committed but visibility is pending',
  resync_required: 'Resynchronization required',
  as_of_visibility_timeout: 'As-of visibility wait timed out',
  cursor_expired: 'Cursor expired',
  cursor_limit_exceeded: 'Cursor limit exceeded',
  cursor_page_too_large: 'Cursor page too large',
  cursor_temporal_not_supported: 'Cursor temporal navigation not supported',
  unknown_db: 'Unknown database',
  unknown_repo: 'Unknown repository',
  unknown_table: 'Unknown table',
  cursor_not_found: 'Cursor not found',
  not_found: 'Not found',
  exists: 'Already exists',
  still_referenced: 'Still referenced',
  online_export_not_found: 'Online export not found',
  online_export_unavailable: 'Online export unavailable',
  online_export_already_running: 'Online export already running',
  online_export_scope_unavailable: 'Online export scope unavailable',
  backup_already_running: 'Backup already running',
  backup_unavailable: 'Backup unavailable',
  migration_restart_required: 'Migration restart required',
  migration_state_changed: 'Migration state changed',
  migration_residual_lag: 'Migration residual lag',
  replication_destination_bound: 'Replication destination bound',
  replication_destination_quarantined: 'Replication destination quarantined',
  pending_creation_barrier: 'Subscription creation pending',
  index_drain_in_progress: 'Index drain in progress',
  server_shutting_down: 'Server shutting down',
  result_too_large: 'Result too large',
  schema_migration_in_progress: 'A schema migration is in progress',
  schema_migration_in_doubt: 'A schema migration is unresolved',
  schema_migration_checksum_mismatch: 'Schema migration checksum mismatch',
  schema_migration_gap: 'Schema migration ordinal gap',
  schema_migration_predecessor_mismatch: 'Schema migration predecessor mismatch',
  schema_migration_follower_read_only: 'Schema migrations are refused on a follower',
  schema_migration_durability_unavailable: 'Schema migration journal is unavailable',
  schema_migration_postcondition_failed: 'Schema migration postcondition failed',
  schema_migration_identity_mismatch: 'Schema migration targets a different database',
  schema_migration_operation_deferred: 'Schema migration operation is deferred',
  server_busy: 'Server busy',
  user_exists: 'User already exists',
  tx_not_found: 'Transaction handle not found',
  tx_too_large: 'Transaction too large',
  tx_handle_conflict: 'Transaction handle conflict',
  timeout: 'Execution time budget exceeded',
  lock_timeout: 'Lock timeout',
  read_only_replica: 'Node is a read-only replica',
  online_backup_follower_read_only: 'Online backup control is refused on a follower',
  permission_denied: 'Permission denied',
  hmac_required: 'HMAC tag required',
  hmac_mismatch: 'HMAC tag mismatch',
  invalid_owner: 'Invalid owner or group',
  backup_invalid_destination: 'Invalid backup destination',
  backup_io_error: 'Backup I/O error',
});

/** Local prose for a wire fault code; unknown labels render verbatim. */
export function dbFaultDetail(code: string): string {
  return FAULT_CODE_TEXT[code] ?? code;
}

/** Required client recovery action for the dedicated M1 wire fault codes. */
export type FaultClientAction =
  | 'correct_or_refresh_selection'
  | 'refresh_schema_or_correct_table'
  | 'discard_handle'
  | 'refresh_handle'
  | 'inspect_or_idempotent'
  | 'remove_dependencies_or_cascade'
  | 'check_availability'
  | 'inspect_or_wait_job'
  | 'refresh_or_backoff'
  | 'restart_migration'
  | 'refresh_state'
  | 'retry_after_catch_up'
  | 'resolve_binding'
  | 'quarantine_recovery'
  | 'finish_pending_creation'
  | 'wait_for_transition'
  | 'reconnect_and_reconcile'
  | 'reduce_result_size'
  | 'reconcile_migration'
  | 'correct_migration_set'
  | 'connect_to_primary'
  | 'retry_with_backoff'
  | 'check_privileges'
  | 'sign_request';

/** Required client action per dedicated fault label (codes 38..=84). */
export const FAULT_CODE_CLIENT_ACTION: Readonly<Record<string, FaultClientAction>> = Object.freeze({
  unknown_db: 'correct_or_refresh_selection',
  unknown_repo: 'correct_or_refresh_selection',
  unknown_table: 'refresh_schema_or_correct_table',
  cursor_not_found: 'discard_handle',
  not_found: 'refresh_handle',
  exists: 'inspect_or_idempotent',
  still_referenced: 'remove_dependencies_or_cascade',
  online_export_not_found: 'discard_handle',
  online_export_unavailable: 'check_availability',
  online_export_already_running: 'inspect_or_wait_job',
  online_export_scope_unavailable: 'refresh_or_backoff',
  backup_already_running: 'inspect_or_wait_job',
  backup_unavailable: 'check_availability',
  migration_restart_required: 'restart_migration',
  migration_state_changed: 'refresh_state',
  migration_residual_lag: 'retry_after_catch_up',
  replication_destination_bound: 'resolve_binding',
  replication_destination_quarantined: 'quarantine_recovery',
  pending_creation_barrier: 'finish_pending_creation',
  index_drain_in_progress: 'wait_for_transition',
  server_shutting_down: 'reconnect_and_reconcile',
  result_too_large: 'reduce_result_size',
  schema_migration_in_progress: 'wait_for_transition',
  schema_migration_in_doubt: 'reconcile_migration',
  schema_migration_checksum_mismatch: 'correct_migration_set',
  schema_migration_gap: 'correct_migration_set',
  schema_migration_predecessor_mismatch: 'refresh_state',
  schema_migration_follower_read_only: 'connect_to_primary',
  schema_migration_durability_unavailable: 'check_availability',
  schema_migration_postcondition_failed: 'reconcile_migration',
  schema_migration_identity_mismatch: 'correct_or_refresh_selection',
  schema_migration_operation_deferred: 'correct_migration_set',
  server_busy: 'retry_with_backoff',
  user_exists: 'inspect_or_idempotent',
  tx_not_found: 'discard_handle',
  tx_too_large: 'discard_handle',
  tx_handle_conflict: 'retry_with_backoff',
  timeout: 'inspect_or_idempotent',
  lock_timeout: 'retry_with_backoff',
  read_only_replica: 'connect_to_primary',
  online_backup_follower_read_only: 'connect_to_primary',
  permission_denied: 'check_privileges',
  hmac_required: 'sign_request',
  hmac_mismatch: 'sign_request',
  invalid_owner: 'correct_or_refresh_selection',
  backup_invalid_destination: 'correct_or_refresh_selection',
  backup_io_error: 'check_availability',
});

/** Required client recovery action for a fault label; undefined for codes 0..=37 and unknown labels. */
export function faultCodeClientAction(code: string): FaultClientAction | undefined {
  return FAULT_CODE_CLIENT_ACTION[code];
}

/**
 * Server error codes that are transient — the same request may succeed on a
 * retry (possibly after a backoff, or against the leader for
 * `read_only_replica`). This is the single canonical classification consumed by
 * both the ws-client and (mirrored in Rust) the node binding.
 *
 * - `timeout` / `lock_timeout` — the op exceeded its time / lock budget.
 * - `tx_conflict` — MVCC/SSI write-conflict; retry the transaction.
 * - `read_only_replica` — the write hit a read-only node; retry against the
 *   leader (a redirect, semantically retryable).
 * - `wal_retention_exceeded` — commit admission refused while the retained
 *   sealed WAL exceeds `durability.wal_retention_max_bytes` under mode
 *   `refuse_writes`; the refusal clears by itself once the drainer truncates
 *   the WAL, then a retried commit succeeds.
 * - `server_busy` — an Argon2 KDF permit could not be acquired before a
 *   user-administration write; the refused creation itself made no change,
 *   so retrying it after a backoff is safe (this is not a promise that other
 *   operations in a surrounding batch did not mutate state).
 * - `online_export_scope_unavailable` — new M1 wire-fault label; retry with
 *   bounded backoff.
 * - `migration_residual_lag` — new M1 wire-fault label; retry after catch-up.
 * - `index_drain_in_progress` — new M1 wire-fault label; wait for the drain
 *   to finish.
 * - `schema_migration_in_progress` — a live migration runner holds the
 *   database; the refused request had no effect.
 * - `schema_migration_follower_read_only` /
 *   `online_backup_follower_read_only` — redirect to the leader, like
 *   `read_only_replica`.
 * - `tx_handle_conflict` — the new handle collided; begin again.
 *
 * NOT here: `timeout`. A batch without a transaction can hit its deadline after
 * some writes were applied, so a blind repeat could apply them twice. The Node
 * binding carries the same set.
 */
export const RETRYABLE_ERROR_CODES: ReadonlySet<string> = new Set([
  'lock_timeout',
  'tx_conflict',
  'read_only_replica',
  'wal_retention_exceeded',
  'server_busy',
  'online_export_scope_unavailable',
  'migration_residual_lag',
  'index_drain_in_progress',
  'schema_migration_in_progress',
  'schema_migration_follower_read_only',
  'tx_handle_conflict',
  'online_backup_follower_read_only',
]);

/** `true` if `code` is a transient failure worth retrying. */
export function isRetryableCode(code: string): boolean {
  return RETRYABLE_ERROR_CODES.has(code);
}

/**
 * `true` if `code` is an optimistic-concurrency (CAS) version conflict
 * (FG-2). The caller should re-read the current version, then retry the
 * write with the fresh `expected_version`. NOT in
 * {@link RETRYABLE_ERROR_CODES} because a blind retry without re-reading
 * would fail identically — the caller MUST re-read first.
 */
export function isVersionConflict(err: unknown): boolean {
  return (
    err instanceof ShamirDbError && err.code === 'version_conflict'
  );
}

/** `true` when a cursor handle was rejected as not found or expired: discard it. */
export function isCursorHandleLost(err: unknown): boolean {
  return (
    err instanceof ShamirDbError &&
    (err.code === 'cursor_not_found' || err.code === 'cursor_expired')
  );
}

/**
 * A typed DB-layer error carrying the server's `code` and a `retryable`
 * classification. Thrown/rejected in place of a plain `Error` for every
 * `DbResponse::Error` the server returns.
 *
 * `message` keeps the human-readable `db error [code]: message` form for
 * logging continuity, but callers should branch on `.code` / `.retryable`.
 */
export class ShamirDbError extends Error {
  /** Server error code (e.g. `"timeout"`, `"validation"`, `"tx_conflict"`). */
  readonly code: string;
  /** Human-readable detail returned by the server (without the code prefix). */
  readonly detail: string;
  /** Whether retrying the same request may succeed (see {@link isRetryableCode}). */
  readonly retryable: boolean;
  /** Required client recovery action, if this code has one (see {@link faultCodeClientAction}). */
  readonly clientAction: FaultClientAction | undefined;

  constructor(code: string, detail: string) {
    super(`db error [${code}]: ${detail}`);
    this.name = 'ShamirDbError';
    this.code = code;
    this.detail = detail;
    this.retryable = isRetryableCode(code);
    this.clientAction = faultCodeClientAction(code);
    // Restore prototype chain (TS target < ES2015 interop safety).
    Object.setPrototypeOf(this, ShamirDbError.prototype);
  }
}

/**
 * Raised when a pending request or a connection attempt exceeds its client-side
 * deadline (Finding 2.2). The server bounds only `Execute` via
 * `max_execution_time_secs` — `Ping`, `TxCommit`, `CreateScramUser`, or a lost
 * response id would otherwise hang the caller forever. Carries a stable
 * `code: 'client_timeout'` and is always `retryable` (the operation may succeed
 * on a fresh attempt / connection).
 */
export class ShamirTimeoutError extends Error {
  readonly code = 'client_timeout';
  readonly retryable = true;
  /** `"request"` (no response within `requestTimeoutMs`) or `"connect"`. */
  readonly phase: 'request' | 'connect';

  constructor(phase: 'request' | 'connect', timeoutMs: number) {
    super(
      phase === 'connect'
        ? `connection attempt timed out after ${timeoutMs}ms`
        : `request timed out after ${timeoutMs}ms (no server response)`,
    );
    this.name = 'ShamirTimeoutError';
    this.phase = phase;
    Object.setPrototypeOf(this, ShamirTimeoutError.prototype);
  }
}

/** The server closed before the challenge; the handshake version may not match. */
export class HandshakeVersionMismatchError extends Error {
  readonly code = 'handshake_version_mismatch';
  constructor() {
    super('server closed before challenge; handshake version may not match');
    this.name = 'HandshakeVersionMismatchError';
    Object.setPrototypeOf(this, HandshakeVersionMismatchError.prototype);
  }
}

export class ChallengeLayoutError extends Error {
  readonly code = 'challenge_layout';
  constructor(detail: string) {
    super(`invalid challenge layout: ${detail}`);
    this.name = 'ChallengeLayoutError';
    Object.setPrototypeOf(this, ChallengeLayoutError.prototype);
  }
}

/**
 * The server's Ed25519 identity did not match what the client pinned, or the
 * server's `identity_sig` did not verify. Mirrors the Rust reference's
 * `ServerIdentityChanged` / `ServerSignatureInvalid` outcomes of
 * `process_auth_ok` (crates/net/shamir-connect/src/client/handshake.rs). The
 * session is torn down before any application data flows; `reason`
 * distinguishes the two failure modes. Not retryable against the same pin:
 * either the deployment's identity key genuinely rotated (update
 * `trustedPin`) or the connection is intercepted.
 */
export class ServerIdentityChangedError extends Error {
  readonly code = 'server_identity_changed';
  readonly retryable = false;
  readonly reason: 'pin_mismatch' | 'identity_sig_invalid';

  constructor(reason: 'pin_mismatch' | 'identity_sig_invalid', detail?: string) {
    super(`server identity changed (${reason})${detail === undefined ? '' : `: ${detail}`}`);
    this.name = 'ServerIdentityChangedError';
    this.reason = reason;
    Object.setPrototypeOf(this, ServerIdentityChangedError.prototype);
  }
}

