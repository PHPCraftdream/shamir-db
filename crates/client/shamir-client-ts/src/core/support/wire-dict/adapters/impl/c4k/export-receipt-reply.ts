/**
 * The typed reply families 0/1/2 of the C4k `QueryRecord` adapter: the
 * online logical-export receipts (`crates/query/shamir-query-types/src/
 * admin/types/ddl/migration_ops.rs`, R3 step 2b).
 *
 * Field tables (declaration-index keyed, verified against the numeric
 * goldens of `read/tests/core/query_record_unit_tests.rs`
 * `typed_export_records_use_numeric_golden_envelopes_and_roundtrip` and
 * `wire_dictionary/step7_leaf_tests/export_*_tests.rs`):
 * - ID 0 `ExportStartReceipt`: `{0: export_id}`;
 * - ID 1 `ExportStatusReceipt`: `{0: export_id, 1: phase, 2: sections,
 *   3: items, 4: bytes, 5: artifact_name?, 6: failure?}` — the two
 *   `Option`s carry `skip_serializing_if = Option::is_none` (absent hole,
 *   decoded `null`), `phase`/`failure` are bare declaration-index enums
 *   (`export_phase_tests.rs` / `export_failure_tests.rs`, snake_case wire
 *   names);
 * - ID 2 `ExportCancelReceipt`: `{0: cancelled}` (a bool).
 */

import type { StrictReader } from '../../../primitives/reader.js';
import type { WireWriter } from '../../../primitives/writer.js';
import {
  writeFieldMap, readFieldMap, invalidIdentifier,
  type ReplyField,
} from './typed-reply-shared.js';

export const EXPORT_PHASE_NAMES: readonly string[] = [
  'waiting_for_gate', 'exporting', 'verifying', 'done', 'failed', 'cancelled',
];

export const EXPORT_FAILURE_NAMES: readonly string[] = [
  'timed_out', 'unsupported_content', 'io', 'verification', 'internal',
];

const EXPORT_START_FIELDS: readonly ReplyField[] = [
  { index: 0, wire: 'export_id', kind: 'string', req: true },
];

const EXPORT_STATUS_FIELDS: readonly ReplyField[] = [
  { index: 0, wire: 'export_id', kind: 'string', req: true },
  { index: 1, wire: 'phase', kind: { bareNames: EXPORT_PHASE_NAMES }, req: true },
  { index: 2, wire: 'sections', kind: 'u64', req: true },
  { index: 3, wire: 'items', kind: 'u64', req: true },
  { index: 4, wire: 'bytes', kind: 'u64', req: true },
  { index: 5, wire: 'artifact_name', kind: 'optStr', req: false },
  { index: 6, wire: 'failure', kind: { bareNames: EXPORT_FAILURE_NAMES }, req: false },
];

const EXPORT_CANCEL_FIELDS: readonly ReplyField[] = [
  { index: 0, wire: 'cancelled', kind: 'bool', req: true },
];

const EXPORT_FIELDS: Readonly<Record<number, readonly ReplyField[]>> = {
  0: EXPORT_START_FIELDS,
  1: EXPORT_STATUS_FIELDS,
  2: EXPORT_CANCEL_FIELDS,
};

/** Read one export receipt payload (reply id 0/1/2) after the envelope id
 * was consumed; returns the full `{typedReply: id, ...members}` record. */
export function readExportReply(reader: StrictReader, id: number, depth: number): Record<string, unknown> {
  const fields = EXPORT_FIELDS[id];
  if (fields === undefined) {
    throw invalidIdentifier(`no export reply owns this reply_type_id (${String(id)})`);
  }
  const payload = readFieldMap(reader, fields, `typed reply ${id}`, depth - 1);
  return { typedReply: id, ...payload };
}

/** Write one export receipt payload (reply id 0/1/2); the envelope header
 * `{id: ...}` is written by the caller. */
export function writeExportReply(writer: WireWriter, id: number, payload: Record<string, unknown>, depth: number): void {
  const fields = EXPORT_FIELDS[id];
  if (fields === undefined) {
    throw new TypeError(`QueryRecord typed reply value carries no export reply id`);
  }
  writeFieldMap(writer, fields, payload, depth - 1);
}
