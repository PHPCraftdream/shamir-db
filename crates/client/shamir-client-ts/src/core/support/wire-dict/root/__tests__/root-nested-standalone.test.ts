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

import { StrictReader } from '../../reader.js';
import { WireWriter } from '../../writer.js';
import {
  isSliceEnum,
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
 * The 49 standalone nested-slice accept vectors (round C3 item-4 gap): one
 * type-specific family per nested unit enum / transparent newtype / plain
 * struct whose canonical value and encoding a converted Rust oracle pins
 * (`wire/codec/tests/derive/converted/`). `expected` is the named form the
 * slice codec reads (unit-enum members by wire name, newtypes unwrapped,
 * struct members by wire name with every member written), and the ONLY
 * encoding the Rust `wire_encode` produces for it (canonical, every member
 * present, no `skip_serializing_if` omission fires).
 */
const NESTED_ACCEPT_VECTORS: ReadonlyArray<{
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
    } }];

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
        failures.push(`${row.name}: decoded ${JSON.stringify(decoded)} != expected ${JSON.stringify(row.expected)}`);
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
    expect(NESTED_ACCEPT_VECTORS.length).toBe(49);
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

  it('the nested families are exhaustive over the shared vectors and the generated tables', () => {
    const isSliceType = (type: string): boolean =>
      isSliceEnum(type) || isSliceNewtype(type) || isSliceStruct(type);
    // Every standalone (type-specific family) accept vector whose type the
    // slice owns is in the table, exactly once.
    const tableNames = new Set(NESTED_ACCEPT_VECTORS.map((row) => row.name));
    const standalone = vectors.filter(
      (candidate) => candidate.kind === 'accept' && candidate.family === candidate.type && isSliceType(candidate.type),
    );
    expect(standalone.map((candidate) => candidate.name).sort()).toEqual([...tableNames].sort());
    // Every table row names a type the generated tables own (the dispatch
    // precondition of the Rust table arm).
    for (const row of NESTED_ACCEPT_VECTORS) {
      expect(isSliceType(row.type), row.type).toBe(true);
    }
    // Shared-vector counts: the round C3 root vectors are retained (43 root
    // accepts / 30 root rejects; the tx_begin omitted-isolation canonical
    // frame was added by task #242 continuation 2) and the 49 nested
    // families are appended.
    const rootAccepts = vectors.filter((candidate) => candidate.kind === 'accept' && candidate.family === 'root');
    expect(rootAccepts.length).toBe(43);
    const rootRejects = vectors.filter((candidate) => candidate.kind === 'reject' && candidate.family === 'root');
    expect(rootRejects.length).toBe(30);
    expect(vectors.length).toBe(211);
  });
});
