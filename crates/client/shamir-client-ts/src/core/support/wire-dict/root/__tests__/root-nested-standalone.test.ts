/**
 * Round C3 item-4 gap, continued (task #242): the STANDALONE nested-slice
 * families. Split out of `root-nested.test.ts` by concern: this file owns the
 * per-type canonical accept/reject vectors read directly through
 * `readSliceValue` / `writeSliceValue`; the root-variant integration stays in
 * `root-nested.test.ts`.
 *
 * Every standalone nested accept vector reads to its EXACT named form and
 * re-encodes byte for byte; the shared-vector inventory is count-checked
 * against the JSON fixture.
 */

import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

import { WireStrictError } from '../../primitives/errors.js';
import { StrictReader } from '../../primitives/reader.js';
import { WireWriter } from '../../primitives/writer.js';
import { C4_NESTED_ACCEPT_VECTORS, type NestedAcceptRow } from '../../ids/__tests__/standalone-c4-vectors.js';
import { GRAMMAR_NESTED_ACCEPT_VECTORS } from '../../__tests__/rounds/grammar/grammar-standalone.js';
import { C4E_ACCEPT_GOLDENS } from '../../__tests__/rounds/c4e/c4e-standalone-vectors.js';
import { C4D_NESTED_ACCEPT_VECTORS } from '../../__tests__/rounds/c4d/c4d-standalone-vectors.js';
import { C4HI_NESTED_ACCEPT_VECTORS } from '../../__tests__/rounds/c4hi/c4hi-standalone-vectors.js';
// Round C4f: the JSON-backed base58-member standalone rows (the local-hex
// frames of the round live in `__tests__/rounds/c4f/`).
import { C4F_NESTED_ACCEPT_VECTORS } from '../../__tests__/rounds/c4f/c4f-standalone-vectors.js';
import {
  isSliceAdapter,
  isSliceEnum,
  isSliceExtEnum,
  isSliceNewtype,
  isSliceStruct,
  readSliceValue,
  writeSliceValue,
  sliceDepthBudget,
} from '../nested.js';

interface VectorRecord {
  readonly name: string;
  readonly family: string;
  readonly type: string;
  readonly kind: 'accept' | 'reject';
  readonly hex: string;
  readonly error?: string;
  readonly variant?: string;
}

const vectors = JSON.parse(readFileSync(new URL(
  '../../../../../../../../query/shamir-query-types/src/wire/tests/wire_dictionary/vectors/numeric_vectors.json',
  import.meta.url,
), 'utf8')) as readonly VectorRecord[];

/** The standalone ForeignKeyDto rejects, read through the slice codec. */
const STANDALONE_REJECT_NAMES = [
  'reject-foreign-key-dto-wrong-member-type',
  'reject-foreign-key-dto-enum-out-of-range',
] as const;

function bytesOfHex(hex: string): Uint8Array {
  if (hex.length === 0 || hex.length % 2 !== 0 || !/^[0-9a-f]*$/.test(hex)) {
    throw new Error(`malformed vector hex "${hex}"`);
  }
  const out = new Uint8Array(hex.length / 2);
  for (let i = 0; i < out.length; i += 1) {
    out[i] = Number.parseInt(hex.slice(i * 2, i * 2 + 2), 16);
  }
  return out;
}

function hexOf(bytes: Uint8Array): string {
  return Array.from(bytes)
    .map((byte) => byte.toString(16).padStart(2, '0'))
    .join('');
}

/**
 * The standalone nested-slice accept vectors (round C3 item-4 gap; 93 here
 * plus the 23 of `C4_NESTED_ACCEPT_VECTORS`, the 19 grammar rows, the 8 C4e
 * goldens and the 15 of `C4D_NESTED_ACCEPT_VECTORS`: 158 pre-C4f rows in
 * total, and the 23-row C4f table brings the spread to a lower bound of 181):
 * one type-specific family per nested unit enum / externally tagged enum /
 * transparent newtype / plain
 * struct whose canonical value and encoding a converted Rust oracle pins
 * (`wire/codec/tests/derive/converted/`). `expected` is the named form the
 * slice codec reads (unit-enum members by wire name, newtypes unwrapped,
 * struct and newtype variants as discriminated objects, struct members by
 * wire name with every member written), and the ONLY
 * encoding the Rust `wire_encode` produces for it (canonical, every member
 * present, no `skip_serializing_if` omission fires).
 */
const NESTED_BASE_ACCEPT_VECTORS: ReadonlyArray<{
  readonly name: string;
  readonly type: string;
  readonly expected: unknown;
}> = [
  { name: 'activity-kind-canonical', type: 'ActivityKind', expected: 'sessions' },
  { name: 'activity-request-state-canonical', type: 'ActivityRequestState', expected: 'running' },
  { name: 'activity-scope-canonical', type: 'ActivityScope', expected: 'all' },
  { name: 'activity-tx-state-canonical', type: 'ActivityTxState', expected: 'active' },
  { name: 'agg-func-canonical', type: 'AggFunc', expected: 'count' },
  { name: 'cancel-outcome-canonical', type: 'CancelOutcome', expected: 'cancelled' },
  { name: 'filter-expr-op-canonical', type: 'FilterExprOp', expected: 'add' },
  { name: 'fk-action-canonical', type: 'FkAction', expected: 'cascade' },
  { name: 'isolation-level-canonical', type: 'IsolationLevel', expected: 'snapshot' },
  { name: 'order-direction-canonical', type: 'OrderDirection', expected: 'asc' },
  { name: 'result-encoding-canonical', type: 'ResultEncoding', expected: 'name' },
  { name: 'value-compare-op-canonical', type: 'ValueCompareOp', expected: 'eq' },
  { name: 'visibility-pending-reason-canonical', type: 'VisibilityPendingReason', expected: 'timeout' },
  { name: 'write-op-canonical', type: 'WriteOp', expected: 'insert' },
  { name: 'api-token-channels-canonical', type: 'ApiTokenChannels', expected: 'rest' },
  { name: 'api-token-mode-canonical', type: 'ApiTokenMode', expected: 'read_only' },
  { name: 'status-role-canonical', type: 'StatusRole', expected: 'follower' },
  { name: 'status-stamp-outcome-canonical', type: 'StatusStampOutcome', expected: 'created' },
  { name: 'cursor-id-canonical', type: 'CursorId', expected: 5 },
  { name: 'request-exec-id-canonical', type: 'RequestExecId', expected: 5 },
  { name: 'secret-string-canonical', type: 'SecretString', expected: 'pw' },
  { name: 'alter-function-op-canonical', type: 'AlterFunctionOp', expected: {
      alter_function: 'db0',
      optimize: 'db0',
    } },
  { name: 'api-token-view-canonical', type: 'ApiTokenView', expected: {
      id: 'db0',
      label: 'db0',
      owner: 'db0',
      mode: 'read_only',
      channels: 'rest',
      databases: ['db0'],
      created_at_ns: 3,
      expires_at_ns: 3,
      revoked_at_ns: 3,
    } },
  { name: 'bind-validator-op-canonical', type: 'BindValidatorOp', expected: {
      bind_validator: 'db0',
      db: 'db0',
      repo: 'db0',
      table: 'db0',
      ops: ['insert'],
      priority: 3,
    } },
  { name: 'change-password-secrets-canonical', type: 'ChangePasswordSecrets', expected: {
      client_proof_old: new Uint8Array([1, 2]),
      new_salt: new Uint8Array([1, 2]),
      new_stored_key: new Uint8Array([1, 2]),
      new_server_key: new Uint8Array([1, 2]),
    } },
  { name: 'check-function-op-canonical', type: 'CheckFunctionOp', expected: {
      check_function: {
        lang: 'db0',
        wasm: 'db0',
        source: 'db0',
        optimize: 'db0',
      },
    } },
  { name: 'check-function-spec-canonical', type: 'CheckFunctionSpec', expected: {
      lang: 'db0',
      wasm: 'db0',
      source: 'db0',
      optimize: 'db0',
    } },
  { name: 'compare-dto-canonical', type: 'CompareDto', expected: {
      other: ['db0'],
      op: 'db0',
    } },
  { name: 'create-function-op-canonical', type: 'CreateFunctionOp', expected: {
      create_function: 'db0',
      source: 'db0',
      wasm: 'db0',
      replace: true,
      visibility: 'db0',
      security: 'db0',
      secret_grants: ['db0'],
      net_grants: ['db0'],
      lang: 'db0',
      optimize: 'db0',
      hmac: 'db0',
    } },
  { name: 'create-validator-op-canonical', type: 'CreateValidatorOp', expected: {
      create_validator: 'db0',
      source: 'db0',
      wasm: 'db0',
      replace: true,
      hmac: 'db0',
    } },
  { name: 'created-api-token-canonical', type: 'CreatedApiToken', expected: {
      id: 'db0',
      token: 'pw',
      label: 'db0',
      owner: 'db0',
      mode: 'read_only',
      channels: 'rest',
      databases: ['db0'],
      created_at_ns: 3,
      expires_at_ns: 3,
    } },
  { name: 'drop-function-op-canonical', type: 'DropFunctionOp', expected: {
      drop_function: 'db0',
      if_exists: true,
      hmac: 'db0',
    } },
  { name: 'drop-table-op-canonical', type: 'DropTableOp', expected: {
      drop_table: 'db0',
      repo: 'db0',
      hmac: 'db0',
      if_exists: true,
      cascade: true,
    } },
  { name: 'drop-validator-op-canonical', type: 'DropValidatorOp', expected: {
      drop_validator: 'db0',
      if_exists: true,
      hmac: 'db0',
    } },
  { name: 'foreign-key-dto-canonical', type: 'ForeignKeyDto', expected: {
      ref_table: 'db0',
      ref_field: 'db0',
      on_delete: 'cascade',
      on_update: 'cascade',
    } },
  { name: 'remove-schema-rule-op-canonical', type: 'RemoveSchemaRuleOp', expected: {
      remove_schema_rule: 'db0',
      repo: 'db0',
      path: ['db0'],
    } },
  { name: 'rename-function-op-canonical', type: 'RenameFunctionOp', expected: {
      rename_function: 'db0',
      to: 'db0',
    } },
  { name: 'rename-table-op-canonical', type: 'RenameTableOp', expected: {
      rename_table: 'db0',
      to: 'db0',
      repo: 'db0',
    } },
  { name: 'rename-validator-op-canonical', type: 'RenameValidatorOp', expected: {
      rename_validator: 'db0',
      to: 'db0',
    } },
  { name: 'retention-canonical', type: 'Retention', expected: {
      max_age_secs: 3,
      max_count: 3,
      min_count: 3,
    } },
  { name: 'schema-migration-metadata-canonical', type: 'SchemaMigrationMetadata', expected: {
      id: 'db0',
      ordinal: 3,
      display_name: 'db0',
      canonical_version: 3,
    } },
  { name: 'shape-stats-page-canonical', type: 'ShapeStatsPage', expected: {
      rows: [{
        shape_hex: 'db0',
        executions: 3,
        total_nanos: 3,
        errors: 3,
      }],
      other: {
        executions: 3,
        total_nanos: 3,
        errors: 3,
      },
      tracked: 3,
      truncated: true,
    } },
  { name: 'shape-stats-totals-canonical', type: 'ShapeStatsTotals', expected: {
      executions: 3,
      total_nanos: 3,
      errors: 3,
    } },
  { name: 'status-replication-canonical', type: 'StatusReplication', expected: {
      db: 'db0',
      repo: 'db0',
      gap_versions_merged: 3,
      age: 3,
      receipt_age_ns: 3,
    } },
  { name: 'status-wal-canonical', type: 'StatusWal', expected: {
      backend_mem: true,
      watermark_w: 3,
      recoverable_through: 3,
      pending_versions: 3,
      first_pending_version: 3,
      first_pending_age_ns: 3,
      sync_now_calls: 3,
      sync_rounds: 3,
      sync_coalesced: 3,
      sync_errors: 3,
      sync_duration_ns: 3,
    } },
  { name: 'unbind-validator-op-canonical', type: 'UnbindValidatorOp', expected: {
      unbind_validator: 'db0',
      db: 'db0',
      repo: 'db0',
      table: 'db0',
    } },
  // Task #242 continuation 2: the simple batch-op payload structs, pinned
  // byte for byte by the converted batch-op oracle
  // (`batch_op_tests.rs::batch_op_hand_derived_numeric_bytes_pin_the_simple_payloads`).
  // Every skipped default decodes through its pinned `dv`.
  { name: 'create-db-op-canonical', type: 'CreateDbOp', expected: {
      create_db: 'x',
      if_not_exists: false,
    } },
  { name: 'drop-db-op-canonical', type: 'DropDbOp', expected: {
      drop_db: 'x',
      hmac: null,
      cascade: false,
      if_exists: false,
    } },
  { name: 'get-buffer-config-op-canonical', type: 'GetBufferConfigOp', expected: {
      get_buffer_config: 'x',
      repo: 'main',
    } },
  // Round C4a: the externally tagged enums with unit and struct variants,
  // pinned byte for byte by the converted read-side oracle
  // (`converted/read_side/visibility_tests.rs` lines 43-113). A unit variant
  // decodes to the bare wire string (C3 unit-enum shape); a struct variant
  // decodes to the discriminated object `{ variant: <wire>, ...members }`.
  { name: 'visibilitywait-strict', type: 'VisibilityWait', expected: 'strict' },
  { name: 'visibilitywait-bounded-zero', type: 'VisibilityWait', expected: {
      variant: 'bounded',
      timeout_ms: 0,
    } },
  { name: 'visibilitywait-bounded-five', type: 'VisibilityWait', expected: {
      variant: 'bounded',
      timeout_ms: 5,
    } },
  { name: 'visibilitywait-bounded-u64-max', type: 'VisibilityWait', expected: {
      variant: 'bounded',
      timeout_ms: 18446744073709551615n,
    } },
  { name: 'visibilitystate-visible', type: 'VisibilityState', expected: 'visible' },
  { name: 'visibilitystate-pending-timeout', type: 'VisibilityState', expected: {
      variant: 'pending',
      visible_through: 3,
      blocking_version: 4,
      reason: 'timeout',
    } },
  { name: 'visibilitystate-pending-reopen-required', type: 'VisibilityState', expected: {
      variant: 'pending',
      visible_through: 3,
      blocking_version: 4,
      reason: 'reopen_required',
    } },
  // Wire recount (25 bytes total): 81 01 83 = map(1) + enum prefix + variant payload map(3);
  // key 0: cf ff ff ff ff ff ff ff fe = UINT64 marker + 8 payload bytes, visible_through = u64::MAX - 1 (9 bytes);
  // key 1: 01 (1 byte); key 1 payload: cf ff ff ff ff ff ff ff ff = UINT64 + 8 bytes, blocking_version = u64::MAX (9 bytes);
  // key 2: 02 (1 byte); reason id: 00 = Timeout (1 byte). 4 + 9 + 1 + 9 + 1 + 1 = 25.
  // Second recount (byte enumeration, 25 bytes): 81 01 83 00 cf ff ff ff ff ff
  // ff ff fe 01 cf ff ff ff ff ff ff ff ff 02 00 = 50 hex digits.
  { name: 'visibilitystate-pending-u64-boundary', type: 'VisibilityState', expected: {
      variant: 'pending',
      visible_through: 18446744073709551614n,
      blocking_version: 18446744073709551615n,
      reason: 'timeout',
    } },
  // Round C4a continuation: the newly eligible externally tagged enums
  // `GroupRef` (`converted/read_side/untagged/group_ref_tests.rs` lines
  // 14-87) and `ListOp` (`converted/read_side/tagged/list_op_tests.rs`
  // lines 44-112). Both struct variants decode to the discriminated object
  // `{ variant: <wire>, ...members }`.
  // Recount (9 bytes): 81 00 = map(1) {variant id 0 (Name)}, 81 00 = payload
  // map(1) {member 0}, a4 = fixstr marker (1 byte), "devs" = 4 UTF-8 bytes.
  // 2 + 2 + 5 = 9.
  { name: 'groupref-name-devs', type: 'GroupRef', expected: {
      variant: 'Name',
      name: 'devs',
    } },
  // Recount (5 bytes): 81 00 81 00 a0 — fixstr(0) empty name. 1+1+1+1+1 = 5.
  { name: 'groupref-name-empty', type: 'GroupRef', expected: {
      variant: 'Name',
      name: '',
    } },
  { name: 'groupref-id-three', type: 'GroupRef', expected: {
      variant: 'Id',
      id: 3,
    } },
  { name: 'groupref-id-zero', type: 'GroupRef', expected: {
      variant: 'Id',
      id: 0,
    } },
  // Recount (13 bytes): 81 01 81 00 cf + 8 payload bytes (u64::MAX).
  { name: 'groupref-id-u64-max', type: 'GroupRef', expected: {
      variant: 'Id',
      id: 18446744073709551615n,
    } },
  { name: 'listop-databases', type: 'ListOp', expected: 'databases' },
  { name: 'listop-repos', type: 'ListOp', expected: 'repos' },
  // Recount (16 bytes): 81 02 = map(1) {2 (Tables)}, 81 00 = payload map(1)
  // {member 0 (repo)}, ab = fixstr(11), "tables-repo" (11 bytes; the pinned
  // `default_repo` is NOT applied on encode because the member is present).
  { name: 'listop-tables', type: 'ListOp', expected: {
      variant: 'tables',
      repo: 'tables-repo',
    } },
  // Recount (31 bytes): 81 03 82 00 ac "orders-table"(12) 01 ac
  // "indexes-repo"(12). 4 + 13 + 1 + 13 = 31.
  { name: 'listop-indexes', type: 'ListOp', expected: {
      variant: 'indexes',
      table: 'orders-table',
      repo: 'indexes-repo',
    } },
  { name: 'listop-users', type: 'ListOp', expected: 'users' },
  // Recount (3 bytes): 81 05 80 — payload map(0): the Option member `folder`
  // is None and OMITTED (skip_serializing_if), so the decoded named form is
  // `folder: null` (serde missing_field → None).
  { name: 'listop-functions-none', type: 'ListOp', expected: {
      variant: 'functions',
      folder: null,
    } },
  // Recount (21 bytes): 81 05 81 00 b0 "analytics-folder"(16). 4 + 1 + 16 = 21.
  { name: 'listop-functions-some', type: 'ListOp', expected: {
      variant: 'functions',
      folder: 'analytics-folder',
    } },
  { name: 'listop-validators', type: 'ListOp', expected: 'validators' },
  { name: 'listop-function-folders-none', type: 'ListOp', expected: {
      variant: 'function_folders',
      parent: null,
    } },
  // Recount (18 bytes): 81 07 81 00 ad "parent-folder"(13). 4 + 1 + 13 = 18.
  { name: 'listop-function-folders-some', type: 'ListOp', expected: {
      variant: 'function_folders',
      parent: 'parent-folder',
    } },
  // Round C4c-1: the buffer/repo structs whose `usize` members kept them out
  // before (`usize` is now the terminal `u64` tag, pinned by the ActivityRow
  // Session golden); oracle `converted/ddl_side/repo_repl_source_tests/
  // buffer_config_tests.rs`.
  // Recount (9 bytes): 84 = fixmap(4), then pairs 00 00 / 01 00 / 03 00 /
  // 04 00 — the Option `ttl_ms` (id 2) is None and OMITTED.
  { name: 'buffer-config-dto-minimal', type: 'BufferConfigDto', expected: {
      max_bytes: 0,
      max_entries: 0,
      ttl_ms: null,
      flush_interval_ms: 0,
      flush_batch_size: 0,
    } },
  // Recount (20 bytes): 83 = fixmap(3); 00 a1 74 = {0: "t"} (3); 01 a4 "main"
  // = {1: "main"} (6); 02 + the nine-byte BufferConfigDto payload above.
  // 1 + 3 + 6 + 1 + 9 = 20. Second recount: 40 hex digits, even.
  { name: 'set-buffer-config-op-minimal', type: 'SetBufferConfigOp', expected: {
      set_buffer_config: 't',
      repo: 'main',
      config: {
        max_bytes: 0,
        max_entries: 0,
        ttl_ms: null,
        flush_interval_ms: 0,
        flush_batch_size: 0,
      },
    } },
  // Round C4c-1: the NEWTYPE-variant enums. A unit variant decodes to the
  // bare wire string; a NEWTYPE variant decodes to the discriminated object
  // `{ variant: <wire>, <member wire>: value }` (the single member wire is
  // the snapshot's "0"). Oracles:
  // `converted/read_side/untagged/aggregate_field_tests.rs` lines 15-27,
  // `num_dto_tests.rs` lines 17-38, `select_expr_value_tests.rs` lines 20-56,
  // `converted/roots_side/execute_oracle_tests.rs` lines 200-220 (BatchLimits).
  // Recount (5 bytes): 81 00 = {variant id 0 (Field)}, 91 = fixarray(1),
  // a1 78 = "x". 2 + 1 + 2 = 5.
  { name: 'aggregate-field-x', type: 'AggregateField', expected: {
      variant: 'Field',
      '0': ['x'],
    } },
  // Recount (3 bytes): 81 00 {Field}, 90 = fixarray(0). 2 + 1 = 3.
  { name: 'aggregate-field-empty', type: 'AggregateField', expected: {
      variant: 'Field',
      '0': [],
    } },
  // Recount (1 byte): the bare unit id 01 (All).
  { name: 'aggregate-field-all', type: 'AggregateField', expected: 'All' },
  // Recount (3 bytes): 81 00 {Int}, 05 = positive fixint 5. 2 + 1 = 3.
  { name: 'num-dto-int-5', type: 'NumDto', expected: {
      variant: 'Int',
      '0': 5,
    } },
  // Recount (11 bytes): 81 01 {F64}, cb = float64 marker, 3f f8 00 00 00 00
  // 00 00 = 1.5. 2 + 1 + 8 = 11. Second recount: 22 hex digits, even.
  { name: 'num-dto-f64-1-5', type: 'NumDto', expected: {
      variant: 'F64',
      '0': 1.5,
    } },
  // Recount (1 byte): the bare unit id 00 (Null).
  { name: 'select-expr-value-null', type: 'SelectExprValue', expected: 'Null' },
  // Recount (3 bytes): 81 01 {Bool}, c3 = true. 2 + 1 = 3.
  { name: 'select-expr-value-bool-true', type: 'SelectExprValue', expected: {
      variant: 'Bool',
      '0': true,
    } },
  // Recount (3 bytes): 81 02 {Int}, 05. 2 + 1 = 3.
  { name: 'select-expr-value-int-5', type: 'SelectExprValue', expected: {
      variant: 'Int',
      '0': 5,
    } },
  // Recount (11 bytes): 81 03 {Float}, cb + 3f f8 00 00 00 00 00 00 = 1.5.
  { name: 'select-expr-value-float-1-5', type: 'SelectExprValue', expected: {
      variant: 'Float',
      '0': 1.5,
    } },
  // Recount (4 bytes): 81 04 {String}, a1 78 = "x". 2 + 2 = 4.
  { name: 'select-expr-value-string-x', type: 'SelectExprValue', expected: {
      variant: 'String',
      '0': 'x',
    } },
  // Recount (41 bytes): 8a = fixmap(10); pairs 00 32 / 01 0a / 02 1e /
  // 03 ce 00 a0 00 00 / 04 04 / 05 cd 03 e8 / 06 cd 27 10 / 07 ce 00 0f 42 40 /
  // 08 ce 00 01 86 a0 / 09 ce 00 0f 42 40 — the `BatchLimits::default()`
  // golden of `execute_oracle_tests.rs` (`LIMITS_NUMERIC`, 41 bytes,
  // second recount: 82 hex digits, even).
  { name: 'batch-limits-default', type: 'BatchLimits', expected: {
      max_queries: 50,
      max_dependency_depth: 10,
      max_execution_time_secs: 30,
      max_result_size: 10485760,
      max_nesting_depth: 4,
      max_iterations: 1000,
      max_total_queries: 10000,
      max_total_work: 1000000,
      max_page_size: 100000,
      max_offset: 1000000,
    } },
  // Round C4c-1 continuation: the pre-existing per-type accept vectors of
  // `ActivityRow` (family `admin`) and `ResourceRef` (family `batch`) are
  // now slice-owned and join the table. Goldens:
  // `converted/admin_side/activity_row_tests.rs` lines 105-110 (Session:
  // `81 00 87 00 01 01 a1 61 02 a1 74 03 02 04 03 05 04 06 05`) and
  // lines 146-149 (Cursor: `81 03 86 00 0b 01 01 02 a1 61 03 a1 74 04 02
  // 05 03`); `converted/batch_side/resource_ref_tests.rs` lines 45-99 (one
  // golden per STRUCT variant). Recounts beside each vector.
  // Recount (19 bytes): 81 00 = {variant id 0 (session)}, 87 = fixmap(7);
  // pairs 00 01 / 01 a1 61 / 02 a1 74 / 03 02 / 04 03 / 05 04 / 06 05.
  // 2 + 1 + 2 + 3 + 3 + 2 + 2 + 2 + 2 = 19. Second recount: 38 hex digits, even.
  { name: 'activity-row-session', type: 'ActivityRow', expected: {
      variant: 'session',
      session_handle: 1,
      user: 'a',
      transport: 't',
      created_at_ns: 2,
      idle_ns: 3,
      open_transactions: 4,
      open_cursors: 5,
    } },
  // Recount (17 bytes): 81 03 = {variant id 3 (cursor)}, 86 = fixmap(6);
  // pairs 00 0b / 01 01 / 02 a1 61 / 03 a1 74 / 04 02 / 05 03.
  // 2 + 1 + 2 + 2 + 3 + 3 + 2 + 2 = 17. Second recount: 34 hex digits, even.
  { name: 'activity-row-cursor', type: 'ActivityRow', expected: {
      variant: 'cursor',
      cursor_id: 11,
      session_handle: 1,
      user: 'a',
      table: 't',
      pinned_version: 2,
      open_ns: 3,
    } },
  // Recount (7 bytes): 81 00 = {0 (Database)}, 81 00 = payload map(1),
  // a2 64 62 = "db". 2 + 2 + 3 = 7. Second recount: 14 hex digits, even.
  { name: 'resource-ref-database', type: 'ResourceRef', expected: {
      variant: 'Database',
      database: 'db',
    } },
  // Recount (13 bytes): 81 01 = {1 (Store)}, 81 00, 92 = fixarray(2),
  // a2 64 62 = "db" (3), a4 6d 61 69 6e = "main" (5). 2 + 2 + 1 + 3 + 5 = 13.
  // Second recount: 26 hex digits, even.
  { name: 'resource-ref-store', type: 'ResourceRef', expected: {
      variant: 'Store',
      store: ['db', 'main'],
    } },
  // Recount (19 bytes): 81 02 = {2 (Table)}, 81 00, 93 = fixarray(3),
  // "db" (3) + "main" (5) + a5 75 73 65 72 73 = "users" (6).
  // 2 + 2 + 1 + 3 + 5 + 6 = 19. Second recount: 38 hex digits, even.
  { name: 'resource-ref-table', type: 'ResourceRef', expected: {
      variant: 'Table',
      table: ['db', 'main', 'users'],
    } },
  // Recount (7 bytes): 81 03 = {3 (Function)}, 81 00, a2 66 6e = "fn".
  // 2 + 2 + 3 = 7. Second recount: 14 hex digits, even.
  { name: 'resource-ref-function', type: 'ResourceRef', expected: {
      variant: 'Function',
      function: 'fn',
    } },
  // Recount (13 bytes): 81 04 = {4 (FunctionFolder)}, 81 00, 92 = fixarray(2),
  // a4 74 65 61 6d = "team" (5), a2 66 6e = "fn" (3). 2 + 2 + 1 + 5 + 3 = 13.
  // Second recount: 26 hex digits, even.
  { name: 'resource-ref-function-folder', type: 'ResourceRef', expected: {
      variant: 'FunctionFolder',
      function_folder: ['team', 'fn'],
    } },
  // Recount (5 bytes): 81 05 = {5 (FunctionNamespace)}, 81 00, c3 = true.
  // 2 + 2 + 1 = 5. Second recount: 10 hex digits, even.
  { name: 'resource-ref-function-namespace', type: 'ResourceRef', expected: {
      variant: 'FunctionNamespace',
      function_namespace: true,
    } },
];

/** The base table plus the rounds C4gh and C4c-2 additions (the split-out file). */
const NESTED_ACCEPT_VECTORS: ReadonlyArray<NestedAcceptRow> = [
  ...NESTED_BASE_ACCEPT_VECTORS,
  ...C4_NESTED_ACCEPT_VECTORS,
  ...GRAMMAR_NESTED_ACCEPT_VECTORS,
  ...C4E_ACCEPT_GOLDENS,
  ...C4D_NESTED_ACCEPT_VECTORS,
  ...C4HI_NESTED_ACCEPT_VECTORS,
  ...C4F_NESTED_ACCEPT_VECTORS,
];

/** Structural deep equality: Uint8Array members compare element-wise. */
function deepEq(a: unknown, b: unknown): boolean {
  if (a instanceof Uint8Array && b instanceof Uint8Array) {
    return a.length === b.length && Array.from(a).every((byte, i) => byte === b[i]);
  }
  if (a instanceof Uint8Array || b instanceof Uint8Array) {
    return false;
  }
  if (Array.isArray(a) && Array.isArray(b)) {
    return a.length === b.length && a.every((item, i) => deepEq(item, b[i]));
  }
  if (typeof a === 'object' && a !== null && typeof b === 'object' && b !== null) {
    const keysA = Object.keys(a);
    const keysB = Object.keys(b);
    return keysA.length === keysB.length
      && keysA.every((key) => deepEq((a as Record<string, unknown>)[key], (b as Record<string, unknown>)[key]));
  }
  return a === b;
}

describe('round C3 nested slice: standalone family accept vectors (item-4 gap)', () => {
  const DEPTH = sliceDepthBudget();

  it('every nested accept vector reads to its EXACT named form and re-encodes byte for byte', () => {
    const failures: string[] = [];
    for (const row of NESTED_ACCEPT_VECTORS) {
      const vector = vectors.find((candidate) => candidate.name === row.name && candidate.kind === 'accept');
      if (vector === undefined) {
        failures.push(`missing accept vector "${row.name}"`);
        continue;
      }
      let decoded: unknown;
      try {
        decoded = readSliceValue(new StrictReader(bytesOfHex(vector.hex)), row.type, DEPTH);
      } catch (err) {
        failures.push(`${row.name}: readSliceValue failed: ${String(err)}`);
        continue;
      }
      if (!deepEq(decoded, row.expected)) {
        failures.push(`${row.name}: decoded ${String(JSON.stringify(decoded, (_, v) => (typeof v === 'bigint' ? `${v}n` : v)))} != expected ${String(JSON.stringify(row.expected, (_, v) => (typeof v === 'bigint' ? `${v}n` : v)))}`);
        continue;
      }
      const writer = new WireWriter();
      writeSliceValue(writer, row.type, decoded, DEPTH);
      const reEncoded = hexOf(writer.finish());
      if (reEncoded !== vector.hex) {
        failures.push(`${row.name}: re-encoded ${reEncoded} != ${vector.hex}`);
      }
    }
    expect(failures, `${NESTED_ACCEPT_VECTORS.length} nested vectors`).toEqual([]);
    // Round C4f item 5: the pre-C4f combined standalone table was exactly
    // 158 rows and did NOT include `CorruptRecordRef` (it was outside the
    // slice); `C4F_NESTED_ACCEPT_VECTORS` carries 23 rows (8 item-1 rows
    // including the zero-id accept, 2 `ActivityPage`, 11 `SelectExpr`, 2
    // status-side), of which 22 are new JSON accepts and the pre-existing
    // `CorruptRecordRef` row becomes newly owned — so the combined table is
    // exactly 158 + 23 = 181 rows (no double-count: the pre-existing JSON
    // vector was not part of the previous TS standalone table). Sibling
    // rounds grow the same table, so the shared-file total is a LOWER BOUND.
    expect(NESTED_ACCEPT_VECTORS.length).toBeGreaterThanOrEqual(203);
    // Round C4hi adds 22 rows (6 newly slice-owned existing goldens + 16 new
    // oracle-pinned accepts) to the same table: 158 + 23 + 22 = 203.
  });

  it('the standalone ForeignKeyDto rejects fail with the decode class through the slice codec', () => {
    for (const name of STANDALONE_REJECT_NAMES) {
      const vector = vectors.find((candidate) => candidate.name === name);
      expect(vector?.error, name).toBe('decode');
      expect(
        () => readSliceValue(new StrictReader(bytesOfHex(vector!.hex)), 'ForeignKeyDto', DEPTH),
        name,
      ).toThrowError(expect.objectContaining({ kind: 'decode' }));
    }
  });

  it('the standalone VisibilityState rejects fail through the slice codec (round C4a)', () => {
    // Wrong member type is `decode`; the exact one-entry unknown external
    // variant map `{2: nil}` (`8102c0` — variant id 2 owned by neither
    // `Visible` nor `Pending`) is `invalid-identifier` per the shared
    // typed-error contract (`typed_error_contract.rs` unknown-id case).
    const expectations: Record<string, string> = {
      'reject-visibilitystate-wrong-member-type': 'decode',
      'reject-visibilitystate-unknown-variant': 'invalid-identifier',
    };
    for (const [name, expected] of Object.entries(expectations)) {
      const vector = vectors.find((candidate) => candidate.name === name);
      expect(vector?.error, name).toBe(expected);
      expect(
        () => readSliceValue(new StrictReader(bytesOfHex(vector!.hex)), 'VisibilityState', DEPTH),
        name,
      ).toThrowError(expect.objectContaining({ kind: expected }));
    }
  });

  it('the standalone GroupRef/ListOp rejects fail through the slice codec (round C4a continuation)', () => {
    // Every class is the exact oracle case:
    // - GroupRef unknown outer variant id 2 (`81 02 c0`) is
    //   `invalid-identifier` (`group_ref_tests.rs` line 99);
    // - GroupRef integer where the `name` string is expected (`81 00 81 00
    //   03`) is `decode` (`group_ref_tests.rs` line 112);
    // - ListOp unknown outer variant id 99 (`81 63 c0`) is
    //   `invalid-identifier` (`list_op_tests.rs` line 165);
    // - ListOp nil where the Tables.repo string is expected (`81 02 81 00
    //   c0`) is `decode` (`list_op_tests.rs` line 175).
    const expectations: Record<string, { type: string; kind: string }> = {
      'reject-groupref-unknown-variant': { type: 'GroupRef', kind: 'invalid-identifier' },
      'reject-groupref-wrong-member-type': { type: 'GroupRef', kind: 'decode' },
      'reject-listop-unknown-variant': { type: 'ListOp', kind: 'invalid-identifier' },
      'reject-listop-wrong-member-type': { type: 'ListOp', kind: 'decode' },
    };
    for (const [name, expected] of Object.entries(expectations)) {
      const vector = vectors.find((candidate) => candidate.name === name);
      expect(vector?.error, name).toBe(expected.kind);
      expect(vector?.type, name).toBe(expected.type);
      expect(
        () => readSliceValue(new StrictReader(bytesOfHex(vector!.hex)), expected.type, DEPTH),
        name,
      ).toThrowError(expect.objectContaining({ kind: expected.kind }));
    }
  });

  it('the standalone adapter rejects fail with their oracle classes through the slice codec (round C4c-2)', () => {
    // Every class is the exact oracle case: TableRef nil / map / 3-element /
    // non-string element are `invalid-shape` and the trailing byte is
    // `decode` (`converted/batch_side/table_ref_tests.rs` lines 85-113);
    // RecordId 15-byte / 17-byte bins and a bare integer are `decode`
    // (the exact-16 `ByteArray<16>` bound, `db_message.rs` lines 413-419);
    // DurabilityOverride unknown member / zero retention / wrong member type
    // are `decode` (`repo_ops_tests.rs` lines 230-302); TransactionInfo
    // wrong type / missing status / duplicate id / committed without
    // visibility / indeterminate without commit version / unknown status are
    // `decode` (`transaction_info_tests.rs` lines 115-187).
    const expectations: Readonly<Record<string, { type: string; kind: string }>> = {
      'reject-table-ref-nil': { type: 'TableRef', kind: 'invalid-shape' },
      'reject-table-ref-map': { type: 'TableRef', kind: 'invalid-shape' },
      'reject-table-ref-three-elements': { type: 'TableRef', kind: 'invalid-shape' },
      'reject-table-ref-non-string-element': { type: 'TableRef', kind: 'invalid-shape' },
      'reject-table-ref-trailing-bytes': { type: 'TableRef', kind: 'decode' },
      'reject-record-id-bin15': { type: 'RecordId', kind: 'decode' },
      'reject-record-id-bin17': { type: 'RecordId', kind: 'decode' },
      'reject-record-id-integer': { type: 'RecordId', kind: 'decode' },
      'reject-durability-override-unknown-member': { type: 'DurabilityOverride', kind: 'decode' },
      'reject-durability-override-zero-retention': { type: 'DurabilityOverride', kind: 'decode' },
      'reject-durability-override-wrong-member-type': { type: 'DurabilityOverride', kind: 'decode' },
      'reject-transaction-info-wrong-type': { type: 'TransactionInfo', kind: 'decode' },
      'reject-transaction-info-missing-status': { type: 'TransactionInfo', kind: 'decode' },
      'reject-transaction-info-duplicate-id': { type: 'TransactionInfo', kind: 'decode' },
      'reject-transaction-info-committed-without-visibility': { type: 'TransactionInfo', kind: 'decode' },
      'reject-transaction-info-indeterminate-without-commit-version': { type: 'TransactionInfo', kind: 'decode' },
      'reject-transaction-info-unknown-status': { type: 'TransactionInfo', kind: 'decode' },
    };
    expect(Object.keys(expectations).length).toBe(17);
    for (const [name, expected] of Object.entries(expectations)) {
      const vector = vectors.find((candidate) => candidate.name === name);
      expect(vector?.error, name).toBe(expected.kind);
      expect(vector?.type, name).toBe(expected.type);
      try {
        const reader = new StrictReader(bytesOfHex(vector!.hex));
        readSliceValue(reader, expected.type, DEPTH);
        reader.finish();
        expect.unreachable(`${name} must be rejected`);
      } catch (err) {
        expect(err, name).toBeInstanceOf(WireStrictError);
        expect((err as WireStrictError).kind, name).toBe(expected.kind);
      }
    }
  });

  it('the nested families are exhaustive over the shared vectors and the generated tables', () => {
    const isSliceType = (type: string): boolean =>
      isSliceEnum(type) || isSliceExtEnum(type) || isSliceNewtype(type) || isSliceStruct(type)
      || isSliceAdapter(type);
    // Every standalone (type-specific family) accept vector whose type the
    // slice owns is in the table, exactly once. A vector is type-specific
    // when its family IS the type name (the C3/C4a/C4c-1 hand-derived
    // families) or when it is one of the pre-existing per-type families
    // `admin`/`batch` whose type joined the slice (round C4c-1:
    // `ActivityRow`, `ResourceRef`); root and non-slice families stay out.
    const tableNames = new Set(NESTED_ACCEPT_VECTORS.map((row) => row.name));
    const standalone = vectors.filter(
      (candidate) =>
        candidate.kind === 'accept'
        && isSliceType(candidate.type)
        && (candidate.family === candidate.type || candidate.family === 'admin' || candidate.family === 'batch'),
    );
    expect(standalone.map((candidate) => candidate.name).sort()).toEqual([...tableNames].sort());
    // Every table row names a type the generated tables own (the dispatch
    // precondition of the Rust table arm).
    for (const row of NESTED_ACCEPT_VECTORS) {
      expect(isSliceType(row.type), row.type).toBe(true);
    }
    // Shared-vector counts: the round C3 root vectors are retained (43 root
    // accepts / 30 root rejects; the tx_begin omitted-isolation canonical
    // frame was added by task #242 continuation 2) plus the four round C4a
    // root frames (47) and the two round C4c-2 root frames `get_record` /
    // `tx_committed` (49); the 49 C3 nested families plus the 8 round C4a
    // externally tagged enum families (57), the C4a continuation GroupRef/
    // ListOp goldens (72) and the Rust-only accept goldens of tasks
    // #2105/#2107 (259 on the C4a branch); task #2108 adds 12 (271); round
    // C4c-1 adds 11 newtype-variant / BatchLimits goldens plus 2 AggregateField
    // rejects (13) and 2 buffer vectors (85 standalone rows), and routes the 8
    // `ActivityRow`/`ResourceRef` goldens through the table (93 standalone
    // rows, 284 vectors); task #2106 adds 10 Rust-only accepts (294); round
    // C4gh routes 12 plain-type goldens through the table (105 rows) and
    // appends 11 oracle-pinned rejects (305); round C4c-2 routes 11
    // adapter-owned goldens (116 standalone rows in total) and appends 17
    // adapter rejects plus 2 root frames (335 vectors in total); round C4d
    // adds the `repl` root frame and the C4d/C4f items bring the tree to
    // round C4f item 5: +27 accept vectors (22 slice standalones, 5 root
    // frames) and +16 rejects = 429 vectors (310 accept / 119 reject),
    // 55 root accepts and 181 standalone rows (158 base + the 23-row C4f
    // table, none of whose rows were in the base).
    const rootAccepts = vectors.filter((candidate) => candidate.kind === 'accept' && candidate.family === 'root');
    expect(rootAccepts.length).toBe(55); // round C4f item 5 adds the 5 DbResponse frames
    const rootRejects = vectors.filter((candidate) => candidate.kind === 'reject' && candidate.family === 'root');
    expect(rootRejects.length).toBe(30);
    expect(vectors.length).toBe(464); // 429 (round C4f) + 35 appended by round C4hi (16 accepts + 19 rejects)
  });

  it('the standalone AggregateField rejects fail through the slice codec (round C4c-1)', () => {
    // Both classes are the exact oracle cases
    // (`converted/read_side/untagged/aggregate_field_tests.rs` lines 60-90):
    // the string payload where the `FieldPath` string array is expected
    // (`81 00 a1 78`) is `decode`, and the one-entry unknown-variant map
    // `{2: nil}` (`81 02 c0`) is `invalid-identifier` — never a string at an
    // enum-identifier position.
    const expectations: Record<string, string> = {
      'reject-aggregate-field-wrong-member-type': 'decode',
      'reject-aggregate-field-unknown-variant': 'invalid-identifier',
    };
    for (const [name, expected] of Object.entries(expectations)) {
      const vector = vectors.find((candidate) => candidate.name === name);
      expect(vector?.error, name).toBe(expected);
      expect(vector?.type, name).toBe('AggregateField');
      expect(
        () => readSliceValue(new StrictReader(bytesOfHex(vector!.hex)), 'AggregateField', DEPTH),
        name,
      ).toThrowError(expect.objectContaining({ kind: expected }));
    }
  });

  it('BatchLimits omitted members decode through the pinned defaults and re-encode canonically (round C4c-1)', () => {
    // The pinned `BatchLimits` default functions of
    // `src/ops/batch/req/batch_limits.rs` (oracle:
    // `converted/roots_side/execute_oracle_tests.rs` LIMITS_NUMERIC):
    // encode a named form with every member OMITTED — the writer applies
    // each pinned `dv` and the re-encode is the oracle's 41-byte frame.
    const empty: Record<string, unknown> = {};
    const writer = new WireWriter();
    writeSliceValue(writer, 'BatchLimits', empty, DEPTH);
    const vector = vectors.find((candidate) => candidate.name === 'batch-limits-default');
    expect(vector).toBeDefined();
    expect(hexOf(writer.finish())).toBe(vector!.hex);
    // Decode the EMPTY map `80` (zero members on the wire) twice: every member
    // is omitted, so each value resolves through its pinned default, and each
    // decode re-resolves them identically. A reader whose defaults were broken
    // would fail here (the full oracle frame carries every member).
    const first = readSliceValue(new StrictReader(bytesOfHex('80')), 'BatchLimits', DEPTH) as Record<string, unknown>;
    const second = readSliceValue(new StrictReader(bytesOfHex('80')), 'BatchLimits', DEPTH) as Record<string, unknown>;
    expect(second).toEqual({
      max_queries: 50,
      max_dependency_depth: 10,
      max_execution_time_secs: 30,
      max_result_size: 10485760,
      max_nesting_depth: 4,
      max_iterations: 1000,
      max_total_queries: 10000,
      max_total_work: 1000000,
      max_page_size: 100000,
      max_offset: 1000000,
    });
    expect(first).toEqual(second);
    // The full oracle frame decodes to the same defaults.
    const oracle = readSliceValue(new StrictReader(bytesOfHex(vector!.hex)), 'BatchLimits', DEPTH);
    expect(oracle).toEqual(first);
    // The value decoded from the EMPTY map re-encodes to the exact oracle
    // frame (the encoder writes all ten members: no member has a skip rule).
    const reEncodedWriter = new WireWriter();
    writeSliceValue(reEncodedWriter, 'BatchLimits', first, DEPTH);
    expect(hexOf(reEncodedWriter.finish())).toBe(vector!.hex);
  });

  it('mutating a decoded default ARRAY never changes a later decode (round C4c-1)', () => {
    // Fresh-array regression over the SLICE, non-vacuous: the omitted
    // `CreateFunctionOp` members `secret_grants`/`net_grants` (`Vec<String>`
    // with `default` + `skip_serializing_if = Vec::is_empty`, pinned by the
    // canonical vector `create-function-op-canonical`) decode through the
    // pinned `[]` default as a FRESH array copy per decode. Encode the
    // omission frame: every `Option` member fires `skip_serializing_if`
    // (None → omitted) and both grant arrays are empty (omitted), while
    // `replace` carries a `default` but NO skip predicate so `false` is
    // always written — the canonical frame is fixmap(2) {0: "x", 3: false}
    // = `82 00 a1 78 03 c2` (6 bytes; second recount: 12 hex digits, even).
    const omission: Record<string, unknown> = { create_function: 'x' };
    const writer = new WireWriter();
    writeSliceValue(writer, 'CreateFunctionOp', omission, DEPTH);
    expect(hexOf(writer.finish())).toBe('8200a17803c2');
    const first = readSliceValue(new StrictReader(bytesOfHex('8200a17803c2')), 'CreateFunctionOp', DEPTH) as Record<string, unknown>;
    expect(first['secret_grants']).toEqual([]);
    expect(first['net_grants']).toEqual([]);
    // Mutate the decoded default arrays; a LATER decode of the same bytes
    // must be unaffected (fresh copies, not shared module constants).
    (first['secret_grants'] as string[]).push('mutated');
    (first['net_grants'] as unknown[]).push(1);
    const second = readSliceValue(new StrictReader(bytesOfHex('8200a17803c2')), 'CreateFunctionOp', DEPTH) as Record<string, unknown>;
    expect(second['secret_grants']).toEqual([]);
    expect(second['net_grants']).toEqual([]);
    expect(second['secret_grants']).not.toBe(first['secret_grants']);
  });

  it('a scalar where a struct map is expected throws decode (round C4c-1)', () => {
    // Decision of rounds C1-C4a, now over the new slice types: a scalar at
    // the `BatchLimits` struct site is the `decode` class (the Rust decoder
    // expects the keyed member map), and the bare id of a payload variant at
    // an externally tagged enum site stays `invalid-shape`.
    expect(() => readSliceValue(new StrictReader(new Uint8Array([0x05])), 'BatchLimits', DEPTH))
      .toThrowError(expect.objectContaining({ kind: 'decode' }));
    expect(() => readSliceValue(new StrictReader(new Uint8Array([0xc0])), 'BatchLimits', DEPTH))
      .toThrowError(expect.objectContaining({ kind: 'decode' }));
    expect(() => readSliceValue(new StrictReader(new Uint8Array([0x00])), 'NumDto', DEPTH))
      .toThrowError(expect.objectContaining({ kind: 'invalid-shape' }));
  });

  it('the standalone C4gh rejects fail through the slice codec (round C4gh item 4)', () => {
    // Every class is the exact oracle case over the selected plain types: an unknown UNSIGNED variant identifier of a plain enum is `decode` (At:
    // `at_tests.rs:143-151`; DdlOpKind: `ddl_op_kind_tests.rs:238`; DdlOpState:
    // `ddl_op_state_tests.rs:182,192`; SubAction: `subscription_tests.rs:271`;
    // PurgeScope: `purge_tests.rs:241`), a wrong member type is `decode`
    // (`order_by_tests.rs:98-106`, `purge_tests.rs:245-247`),
    // so is a SECOND enum-map entry (the map length is rejected before the
    // first key/payload is read; `purge_tests.rs:242-245`), an unknown member under `deny_unknown_fields` is `decode`
    // (`order_by_tests.rs:98-106`, `purge_tests.rs:273-279`); an unknown nested variant inside a
    // struct member is `decode` (`subscription_tests.rs:303`).
    const expectations: Record<string, { type: string; kind: string }> = {
      'reject-at-unknown-variant': { type: 'At', kind: 'decode' },
      'reject-ddl-op-kind-unknown-variant': { type: 'DdlOpKind', kind: 'decode' },
      'reject-ddl-op-state-unknown-variant': { type: 'DdlOpState', kind: 'decode' },
      'reject-sub-action-unknown-variant': { type: 'SubAction', kind: 'decode' },
      'reject-purge-scope-unknown-variant': { type: 'PurgeScope', kind: 'decode' },
      'reject-purgescope-wrong-member-type': { type: 'PurgeScope', kind: 'decode' },
      'reject-purgescope-multiple-entries': { type: 'PurgeScope', kind: 'decode' },
      'reject-order-by-item-unknown-member': { type: 'OrderByItem', kind: 'decode' },
      'reject-order-by-item-wrong-member-type': { type: 'OrderByItem', kind: 'decode' },
      'reject-purge-history-unknown-member': { type: 'PurgeHistoryOp', kind: 'decode' },
      'reject-alter-subscription-op-unknown-nested-variant': { type: 'AlterSubscriptionOp', kind: 'decode' },
    };
    for (const [name, expected] of Object.entries(expectations)) {
      const vector = vectors.find((candidate) => candidate.name === name);
      expect(vector?.error, name).toBe(expected.kind);
      expect(vector?.type, name).toBe(expected.type);
      expect(
        () => readSliceValue(new StrictReader(bytesOfHex(vector!.hex)), expected.type, DEPTH),
        name,
      ).toThrowError(expect.objectContaining({ kind: expected.kind }));
    }
  });

  it('OrderByItem omitted direction decodes through the pinned default and re-encodes canonically (round C4gh item 4)', () => {
    // The oracle frame ITEM_ABSENT (`order_by_tests.rs:26`, asserted at lines
    // 75-82): map(1) {0: ["x"]} — `direction` (default asc; no skip predicate,
    // so the re-encode writes it) and the Option `nulls` are absent; the decode
    // restores `direction: 'asc'` and `nulls: null`, and the canonical re-encode
    // is ITEM_DEFAULT (`82 00 91 a1 78 01 00`, 7 bytes; second recount: 14 hex
    // digits, even); the INPUT literal `810091a178` is 5 bytes (1 map hdr +
    // 1 key + 1 array hdr + 2-byte fixstr; second recount: 10 hex digits).
    const decoded = readSliceValue(new StrictReader(bytesOfHex('810091a178')), 'OrderByItem', DEPTH) as Record<string, unknown>;
    expect(decoded).toEqual({ field: ['x'], direction: 'asc', nulls: null });
    const writer = new WireWriter();
    writeSliceValue(writer, 'OrderByItem', decoded, DEPTH);
    expect(hexOf(writer.finish())).toBe('820091a1780100');
    const vector = vectors.find((candidate) => candidate.name === 'order-by-item-asc-field-x');
    expect(vector?.hex).toBe('820091a1780100');
  });

  it('PurgeHistoryOp omitted repo decodes through the pinned default and re-encodes canonically (round C4gh item 4)', () => {
    // The oracle frame (`purge_tests.rs:203-213`): map(3) {0: "users",
    // 2: OlderThanAge{60}, 3: "ab"} — `repo` (default "main", no skip
    // predicate) is absent; the decode restores `repo: 'main'`. INPUT
    // literal `8300a5757365727302810181003c03a26162`: 18 bytes (1 + 7
    // + 6 + 4; second recount: 36 hex digits, even). Canonical re-encode
    // is the oracle's FULL 24-byte frame (hmac IS present, so no member
    // is skipped: 1 + 7 + 6 + 6 + 4 = 24; second recount: 48 hex digits,
    // even), the same bytes as accept vector `purge-history-canonical`.
    const repoAbsent = '8300a5757365727302810181003c03a26162';
    const decoded = readSliceValue(new StrictReader(bytesOfHex(repoAbsent)), 'PurgeHistoryOp', DEPTH) as Record<string, unknown>;
    expect(decoded).toEqual({
      purge_history: 'users',
      repo: 'main',
      scope: { variant: 'older_than_age', age_secs: 60 },
      hmac: 'ab',
    });
    const writer = new WireWriter();
    writeSliceValue(writer, 'PurgeHistoryOp', decoded, DEPTH);
    expect(hexOf(writer.finish())).toBe('8400a5757365727301a46d61696e02810181003c03a26162');
  });
});
