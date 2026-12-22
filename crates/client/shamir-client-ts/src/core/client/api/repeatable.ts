/**
 * Which requests may be repeated after a lost reply. Everything not listed is
 * a write: its outcome is unknown and it is never marked retryable.
 *
 * PLATFORM-AGNOSTIC.
 */

import { BATCH_OP_VARIANTS } from '../../support/wire-dict/adapters/c4m/batch-op.js';

type Rec = Record<string, unknown>;

/** Reads and idempotent closes among the top-level requests. */
const REQUESTS: ReadonlySet<string> = new Set([
  'ping', 'wait_for_visibility', 'status', 'get_record', 'list_auth_keys', 'get_ddl_op_status',
  'create_cursor', 'cancel_cursor', 'tx_rollback', 'repl', 'open_rest_session', 'issue_rest_nonces',
]);

/** Reads and idempotent operations among the batch ops. */
const OPS: ReadonlySet<string> = new Set([
  'from', 'list', 'access_tree', 'describe_function', 'export_function', 'check_function',
  'describe_table', 'describe_repo', 'get_table_schema', 'get_buffer_config', 'list_validators',
  'migration_status', 'changes_since', 'list_activity', 'list_shape_stats', 'backup_status',
  'export_status', 'list_publications', 'list_subscriptions', 'replication_status', 'list_journal_holds',
  'interner_dump', 'interner_touch', 'cancel_request', 'cancel_tx', 'cancel_cursor_admin',
]);

const OP_KEYS: ReadonlySet<string> = new Set(BATCH_OP_VARIANTS.map(([wire]) => wire));

function isRec(value: unknown): value is Rec {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function repeatableBatch(batch: unknown): boolean {
  if (!isRec(batch) || !isRec(batch['queries'])) return false;
  return Object.values(batch['queries']).every((entry) => isRec(entry) && repeatableEntry(entry));
}

function repeatableEntry(entry: Rec): boolean {
  if ('batch' in entry) return repeatableBatch(entry['batch']);
  if ('for_each' in entry) return repeatableBatch(entry['for_each']);
  if ('application_schema' in entry) return entry['operation'] !== 'apply_application_schema_migration';
  const ops = Object.keys(entry).filter((key) => OP_KEYS.has(key));
  return ops.length > 0 && ops.every((op) => OPS.has(op));
}

export function isRepeatable(req: Rec): boolean {
  const op = req['op'];
  if (typeof op !== 'string') return false;
  if (op === 'execute' || op === 'tx_execute') return repeatableBatch(req['batch']);
  return REQUESTS.has(op);
}
