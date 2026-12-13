/**
 * The `QueryRecord` adapter (round C4k; the typed reply family joins in the
 * wn8 merge): the hand-written read-result record terminal
 * (`src/read/core/query_record.rs`). Serialize is a pure passthrough —
 * `Direct` -> `QueryValue::serialize`, `Inserted` -> `InsertedRecord::serialize`,
 * `IdBytes` -> the msgpack `bin` frame — and deserialize routes
 * `deserialize_any` bytes: a `bin` frame is `IdBytes` and every OTHER
 * self-describing value is `Direct(QueryValue)`. Consequence:
 * `Direct(QueryValue::Bin)` encodes as `bin` but the same bytes decode to
 * `IdBytes` (encode-only slot); numeric and named bytes are byte-identical
 * for every slot.
 *
 * Round wn8 (the typed reply family, `query_record.rs` visit_map + the
 * `QueryRecordMapKey` visitor): in wire mode a map whose FIRST key is an
 * UNSIGNED identifier is the typed reply record slot `{reply_type_id:
 * payload}` (`typed_reply_record` + `TypedReplyDto::deserialize`), NOT a
 * `Direct(QueryValue)` map:
 * - id 3 (the reserved seed-repository status) and every id > 7 are
 *   `invalid-identifier` (`ReplyTypeIdVisitor::visit_id`);
 * - ids 0/1/2/4 (the export receipts and the changes-since response) have no
 *   TypeScript payload reader — the migration consumer lane refuses them
 *   with the `decode` class instead of guessing;
 * - ids 5/6/7 carry the schema-migration apply/plan/status results, decoded
 *   member-by-member per the converted goldens
 *   (`reply_family_drift_tests.rs` APPLY_NUMERIC / PLAN_NUMERIC /
 *   STATUS_NUMERIC: declaration-index field maps with skip holes, checksums
 *   as arrays of 32 byte integers, bare enum ids, the base58 `RecordId`
 *   string of `SchemaMigrationTarget`. STATUS keys = the declaration indices
 *   0..9 (pv/target/last_applied_id/ordinal/last_applied_checksum/checksum_
 *   validation/in_flight/error/fence_generation/applied): the golden writes
 *   keys {0,1,3,5,8} — the skipped options 2/4/6/7 and the empty `applied`
 *   list leave holes; key 5 carries the bare `checksum_validation` enum id);
 * - a second envelope entry is `multiple-entries`.
 *
 * Exact golden literals (`converted/read_side/core/query_record_tests.rs`):
 * - `Direct(Int(7))` = `0x07`, `Null` = `0xc0`, `Str("x")` = `a1 "x"`,
 *   `F64(2.0)` = `cb` + 8 bytes, `List([Null])` = `91 c0`,
 *   `Map({"a": 1})` = `81 a1 "a" 01` (six round-trip slots);
 * - `Direct(Bin([1, 2]))` = `c4 02 01 02` encode-only; the same bytes
 *   decode to `IdBytes([1, 2])` (bin routing test).
 * Big, Dec and Set stay unpinned (no sourced golden exists for their
 * encoder output, query_record_tests.rs header) — enumerated, not silently
 * skipped. The `record` ROOT variant is OUT of THIS adapter's scope: it
 * rides the root DbResponse codec (cursor_roots_tests.rs RECORD_NUMERIC =
 * `81 1b 81 00 07` pins its exact bytes), not the QueryRecord terminal.
 *
 * Named-form TS value: the `QueryValue` tree of `../c4j/query-value.js` for
 * `Direct`/`Inserted` (the `InsertedRecord` top-level sort is the encoder
 * site's own rule and is NOT applied here), a raw `Uint8Array` for
 * `IdBytes`, or `{ typedReply: <id>, ...members }` for the typed reply
 * slots (checksum members as `Uint8Array`, enums as their wire names,
 * skipped members as `null` / absent).
 */

import { WireStrictError } from '../../../primitives/errors.js';
import { MAX_SKIP_DEPTH } from '../../../primitives/reader.js';
import type { StrictReader, WireValue } from '../../../primitives/reader.js';
import type { WireWriter } from '../../../primitives/writer.js';
import type { WireDictAdapter } from '../../adapter.js';
import { readQueryValueTree, writeQueryValueTree } from '../c4j/query-value.js';
import { normalizeInt } from '../../../root/common.js';

/** The wire index → member spec of one typed reply payload struct. */
interface ReplyField {
  readonly index: number;
  readonly wire: string;
  readonly kind: ReplyKind;
  /** Required members miss a hole with the `decode` class; optional members
   * decode an absent member as `null` (the Rust `Option` + `skip`). */
  readonly req: boolean;
  /** `Vec` members with `skip_serializing_if = "Vec::is_empty"`: an empty
   * array is OMITTED from the numeric map (never written as the empty
   * array). Only the members with the skip attr carry this flag — e.g. the
   * plan `operations` vec has NO skip attribute and the golden writes the
   * empty array (`04 90`). */
  readonly skipEmpty?: boolean;
}

type ReplyKind =
  | 'u16' | 'u32' | 'u64' | 'string' | 'bool'
  | 'checksum' // `[u8; 32]`: the numeric array-of-32-byte-integers form
  | 'enumChecksumValidation' | 'enumWarning' | 'warningVec'
  | 'base58' // `SchemaMigrationTarget.database_identity` (record_id_wire)
  | 'strVec'
  | { readonly struct: readonly ReplyField[] }
  | { readonly vec: readonly ReplyField[] } // Vec of structs
  | 'unsupportedOption'; // an Option member with no TS payload reader

const APPLY_FIELDS: readonly ReplyField[] = [
  { index: 0, wire: 'protocol_version', kind: 'u16', req: true },
  { index: 1, wire: 'migration_id', kind: 'string', req: true },
  { index: 2, wire: 'ordinal', kind: 'u64', req: true },
  { index: 3, wire: 'checksum', kind: 'checksum', req: true },
  { index: 4, wire: 'status', kind: 'string', req: true },
  { index: 5, wire: 'applied_at_unix_micros', kind: 'u64', req: false },
  { index: 6, wire: 'fence_generation', kind: 'u64', req: false },
  { index: 7, wire: 'error', kind: 'unsupportedOption', req: false },
];

const METADATA_FIELDS: readonly ReplyField[] = [
  { index: 0, wire: 'id', kind: 'string', req: true },
  { index: 1, wire: 'ordinal', kind: 'u64', req: true },
  { index: 2, wire: 'display_name', kind: 'string', req: true },
  { index: 3, wire: 'canonical_version', kind: 'u16', req: true },
];

const PREDECESSOR_FIELDS: readonly ReplyField[] = [
  { index: 0, wire: 'migration_id', kind: 'string', req: false },
  { index: 1, wire: 'ordinal', kind: 'u64', req: true },
  { index: 2, wire: 'checksum', kind: 'checksum', req: true },
];

const PLANNED_OPERATION_FIELDS: readonly ReplyField[] = [
  { index: 0, wire: 'operation_index', kind: 'u32', req: true },
  { index: 1, wire: 'operation_kind', kind: 'string', req: true },
  { index: 2, wire: 'target', kind: 'string', req: true },
  { index: 3, wire: 'work_bound', kind: 'u64', req: false },
  { index: 4, wire: 'dependent_functions', kind: 'strVec', req: true },
  { index: 5, wire: 'affected_database_registrations', kind: 'strVec', req: true },
];

const PLAN_FIELDS: readonly ReplyField[] = [
  { index: 0, wire: 'protocol_version', kind: 'u16', req: true },
  { index: 1, wire: 'migration', kind: { struct: METADATA_FIELDS }, req: true },
  { index: 2, wire: 'checksum', kind: 'checksum', req: true },
  { index: 3, wire: 'predecessor', kind: { struct: PREDECESSOR_FIELDS }, req: true },
  // No skip attribute: the golden writes the empty array (`04 90`).
  { index: 4, wire: 'operations', kind: { vec: PLANNED_OPERATION_FIELDS }, req: true },
  { index: 5, wire: 'total_work_bound', kind: 'u64', req: false },
  { index: 6, wire: 'warnings', kind: 'warningVec', req: true, skipEmpty: true },
  { index: 7, wire: 'recovery_summary', kind: 'string', req: false },
  { index: 8, wire: 'requires_server_wide_fence', kind: 'bool', req: false },
];

const TARGET_FIELDS: readonly ReplyField[] = [
  { index: 0, wire: 'database_identity', kind: 'base58', req: true },
];

const IN_FLIGHT_FIELDS: readonly ReplyField[] = [
  { index: 0, wire: 'migration_id', kind: 'string', req: true },
  { index: 1, wire: 'ordinal', kind: 'u64', req: true },
  { index: 2, wire: 'operation_index', kind: 'u32', req: false },
  { index: 3, wire: 'fence_generation', kind: 'u64', req: true },
  { index: 4, wire: 'status', kind: 'string', req: true },
  { index: 5, wire: 'in_doubt_reason', kind: 'string', req: false },
];

const APPLIED_ENTRY_FIELDS: readonly ReplyField[] = [
  { index: 0, wire: 'id', kind: 'string', req: true },
  { index: 1, wire: 'ordinal', kind: 'u64', req: true },
  { index: 2, wire: 'checksum', kind: 'checksum', req: true },
];

// STATUS keys are the declaration indices of `SchemaMigrationStatusResult`
// (reply_family_drift_tests.rs STATUS_NUMERIC): the golden writes keys
// {0,1,3,5,8} — the skipped options 2/4/6/7 and the empty `applied` list
// leave holes; key 5 carries the bare `checksum_validation` enum id.
const STATUS_FIELDS: readonly ReplyField[] = [
  { index: 0, wire: 'protocol_version', kind: 'u16', req: true },
  { index: 1, wire: 'target', kind: { struct: TARGET_FIELDS }, req: true },
  { index: 2, wire: 'last_applied_id', kind: 'string', req: false },
  { index: 3, wire: 'last_applied_ordinal', kind: 'u64', req: true },
  { index: 4, wire: 'last_applied_checksum', kind: 'checksum', req: false },
  { index: 5, wire: 'checksum_validation', kind: 'enumChecksumValidation', req: true },
  { index: 6, wire: 'in_flight', kind: { struct: IN_FLIGHT_FIELDS }, req: false },
  { index: 7, wire: 'error', kind: 'unsupportedOption', req: false },
  { index: 8, wire: 'fence_generation', kind: 'u64', req: true },
  // `skip_serializing_if = Vec::is_empty`: absent decodes as the empty vec.
  { index: 9, wire: 'applied', kind: { vec: APPLIED_ENTRY_FIELDS }, req: true, skipEmpty: true },
];

const TYPED_REPLY_FIELDS: Readonly<Record<number, readonly ReplyField[]>> = {
  5: APPLY_FIELDS,
  6: PLAN_FIELDS,
  7: STATUS_FIELDS,
};

const CHECKSUM_VALIDATION_NAMES: readonly string[] = [
  'valid', 'missing_body', 'mismatch', 'unknown_version', 'not_checked',
];

const WARNING_NAMES: readonly string[] = [
  'server_global_registration_blast_radius', 'maintenance_fence_required',
  'recovery_requires_postcondition', 'dependency_list_must_be_reviewed',
  'data_dml_not_admitted',
];

function decodeError(message: string): WireStrictError {
  return new WireStrictError('decode', `QueryRecord: ${message}`);
}

function invalidIdentifier(message: string): WireStrictError {
  return new WireStrictError('invalid-identifier', `QueryRecord: ${message}`);
}

/** True when the marker is an unsigned MessagePack integer (0x00-0x7f,
 * uint8/16/32/64). */
function isUnsignedMarker(marker: number): boolean {
  return (marker >= 0x00 && marker <= 0x7f) || marker === 0xcc || marker === 0xcd
    || marker === 0xce || marker === 0xcf;
}

function isSignedMarker(marker: number): boolean {
  return (marker >= 0xe0 && marker <= 0xff) || marker === 0xd0 || marker === 0xd1
    || marker === 0xd2 || marker === 0xd3;
}

function isArrayMarker(marker: number): boolean {
  return (marker >= 0x90 && marker <= 0x9f) || marker === 0xdc || marker === 0xdd;
}

const UTF8 = new TextDecoder('utf-8', { fatal: true, ignoreBOM: true });

/** The direct record map (string / UTF-8 bin keys -> `Direct(QueryValue)`):
 * the `readQueryValueTree` map-entry loop, mirrored verbatim because the map
 * header was already consumed for the typed-slot classification above. */
function readDirectRecordEntries(reader: StrictReader, count: number, depth: number): WireValue {
  const positions = new Map<string, number>();
  const entries: { key: string; value: WireValue }[] = [];
  for (let i = 0; i < count; i += 1) {
    const keyMarker = reader.peekByte();
    if (keyMarker === undefined) {
      throw decodeError('MessagePack input ended early');
    }
    let key: string;
    if (keyMarker === 0xc4 || keyMarker === 0xc5 || keyMarker === 0xc6) {
      // D1 decoder parity: a bin map KEY whose bytes are valid UTF-8 becomes
      // the plain string key; invalid UTF-8 in such a key is REJECTED.
      const bin = reader.readBin();
      try {
        key = UTF8.decode(bin);
      } catch {
        throw decodeError('invalid UTF-8 in a bin map key is not a QueryValue map key');
      }
    } else {
      const read = reader.readKey();
      if (typeof read !== 'string') {
        throw decodeError('an integer map key is not a QueryValue map key');
      }
      key = read;
    }
    const value = readQueryValueTree(reader, depth - 1);
    const existing = positions.get(key);
    if (existing !== undefined) {
      throw decodeError(`duplicate map key: "${key}"`);
    }
    positions.set(key, entries.length);
    entries.push({ key, value });
  }
  return { entries };
}

function readUnsignedId(reader: StrictReader, what: string): number | bigint {
  return reader.readIdentifier(what);
}

function readBoundedInt(reader: StrictReader, max: bigint, wire: string): number | bigint {
  const value = reader.readU64();
  if (value < 0n || value > max) {
    throw decodeError(`member "${wire}" value ${value} out of range`);
  }
  return normalizeInt(value);
}

function readChecksum(reader: StrictReader, wire: string): Uint8Array {
  const count = reader.readArrayHeader();
  if (count !== 32) {
    throw decodeError(`member "${wire}" checksum must hold exactly 32 bytes, got ${count}`);
  }
  const out = new Uint8Array(32);
  for (let i = 0; i < 32; i += 1) {
    const byte = reader.readU64();
    if (byte < 0n || byte > 0xffn) {
      throw decodeError(`member "${wire}" checksum byte ${i} out of range for u8`);
    }
    out[i] = Number(byte);
  }
  return out;
}

function readStringVector(reader: StrictReader, wire: string): string[] {
  const count = reader.readArrayHeader();
  const out: string[] = [];
  for (let i = 0; i < count; i += 1) out.push(reader.readStr());
  return out;
}

function enumName(table: readonly string[], value: number, wire: string): string {
  if (!Number.isSafeInteger(value) || value < 0 || value >= table.length) {
    throw decodeError(`member "${wire}" enum id ${value} outside the declaration order`);
  }
  return table[value]!;
}

/** Read one member value by kind (shared by every payload level). */
function readMember(reader: StrictReader, field: ReplyField, depth: number): unknown {
  switch (field.kind) {
    case 'u16': return readBoundedInt(reader, 0xffffn, field.wire);
    case 'u32': return readBoundedInt(reader, 0xffff_ffffn, field.wire);
    case 'u64': return readBoundedInt(reader, 0xffff_ffff_ffff_ffffn, field.wire);
    case 'string':
    case 'base58': return reader.readStr();
    case 'bool': return reader.readBool();
    case 'checksum': return readChecksum(reader, field.wire);
    case 'enumChecksumValidation': {
      const raw = reader.readU64();
      if (raw < 0n || raw > 4n) throw decodeError(`member "${field.wire}" enum id ${raw} outside the declaration order`);
      return enumName(CHECKSUM_VALIDATION_NAMES, Number(raw), field.wire);
    }
    case 'enumWarning': {
      const raw = reader.readU64();
      if (raw < 0n || raw > 4n) throw decodeError(`member "${field.wire}" enum id ${raw} outside the declaration order`);
      return enumName(WARNING_NAMES, Number(raw), field.wire);
    }
    case 'warningVec': {
      // `Vec<SchemaMigrationWarning>`: the bare enum ids (golden `06 91 01`).
      const count = reader.readArrayHeader();
      const items: string[] = [];
      for (let i = 0; i < count; i += 1) {
        const raw = reader.readU64();
        if (raw < 0n || raw > 4n) throw decodeError(`member "${field.wire}" enum id ${raw} outside the declaration order`);
        items.push(enumName(WARNING_NAMES, Number(raw), field.wire));
      }
      return items;
    }
    case 'strVec': return readStringVector(reader, field.wire);
    case 'unsupportedOption':
      throw decodeError(`member "${field.wire}" has no TypeScript payload reader (migration consumer lane)`);
    default: {
      if ('struct' in field.kind) return readFieldMap(reader, field.kind.struct, field.wire, depth);
      const count = reader.readArrayHeader();
      const items: unknown[] = [];
      for (let i = 0; i < count; i += 1) items.push(readFieldMap(reader, field.kind.vec, `${field.wire}[${i}]`, depth));
      return items;
    }
  }
}

/** The member-id keyed payload struct: required holes and unknown or
 * duplicate member ids are the `decode` class (`deny_unknown_fields`). */
function readFieldMap(reader: StrictReader, fields: readonly ReplyField[], what: string, depth: number): Record<string, unknown> {
  if (depth <= 0) throw decodeError('nested slice depth budget exceeded');
  let count: number;
  try {
    count = reader.readStructHeader();
  } catch (error) {
    if (error instanceof WireStrictError && error.kind === 'invalid-shape') {
      throw decodeError(`${what} payload must be a keyed member map, not a scalar`);
    }
    throw error;
  }
  const seen = new Set<number>();
  const values = new Map<number, unknown>();
  for (let entry = 0; entry < count; entry += 1) {
    const key = readUnsignedId(reader, `${what} member id`);
    if (typeof key !== 'number' || !Number.isSafeInteger(key) || key < 0) {
      throw decodeError(`${what} denies the member index ${String(key)}`);
    }
    const field = fields.find((candidate) => candidate.index === key);
    if (field === undefined) {
      throw decodeError(`${what} denies the unknown member index ${key}`);
    }
    if (seen.has(key)) throw decodeError(`${what} duplicate member index ${key}`);
    seen.add(key);
    values.set(key, readMember(reader, field, depth - 1));
  }
  const out: Record<string, unknown> = {};
  for (const field of fields) {
    if (!seen.has(field.index)) {
      if (field.req) {
        // `Vec` members with `skip_serializing_if = Vec::is_empty` decode an
        // absent member as the empty vec; true `Option`s as `null`.
        if (typeof field.kind === 'object' && 'vec' in field.kind) {
          out[field.wire] = [];
        } else {
          throw decodeError(`${what} missing required member "${field.wire}"`);
        }
        continue;
      }
      out[field.wire] = null;
      continue;
    }
    out[field.wire] = values.get(field.index);
  }
  return out;
}

/** Write one member value by kind (the exact inverse of `readMember`). */
function writeMember(writer: WireWriter, field: ReplyField, raw: unknown, depth: number): void {
  switch (field.kind) {
    case 'u16': case 'u32': case 'u64':
      if (typeof raw !== 'number' && typeof raw !== 'bigint') {
        throw new TypeError(`QueryRecord member "${field.wire}" requires a number or bigint`);
      }
      writer.writeUnsigned(raw);
      return;
    case 'string': case 'base58':
      if (typeof raw !== 'string') throw new TypeError(`QueryRecord member "${field.wire}" requires a string`);
      writer.writeStr(raw);
      return;
    case 'bool':
      if (typeof raw !== 'boolean') throw new TypeError(`QueryRecord member "${field.wire}" requires a boolean`);
      writer.writeBool(raw);
      return;
    case 'checksum': {
      if (!(raw instanceof Uint8Array) || raw.length !== 32) {
        throw new TypeError(`QueryRecord member "${field.wire}" requires a 32-byte Uint8Array`);
      }
      writer.writeArrayHeader(32);
      for (const byte of raw) writer.writeUnsigned(byte);
      return;
    }
    case 'enumChecksumValidation': {
      const index = CHECKSUM_VALIDATION_NAMES.indexOf(raw as string);
      if (index < 0) throw new TypeError(`QueryRecord member "${field.wire}" requires one of ${CHECKSUM_VALIDATION_NAMES.join(', ')}`);
      writer.writeUnsigned(index);
      return;
    }
    case 'enumWarning': {
      const index = WARNING_NAMES.indexOf(raw as string);
      if (index < 0) throw new TypeError(`QueryRecord member "${field.wire}" requires one of ${WARNING_NAMES.join(', ')}`);
      writer.writeUnsigned(index);
      return;
    }
    case 'warningVec': {
      if (!Array.isArray(raw)) throw new TypeError(`QueryRecord member "${field.wire}" requires an array of warning wire names`);
      writer.writeArrayHeader(raw.length);
      for (const item of raw) {
        const index = WARNING_NAMES.indexOf(item as string);
        if (index < 0) throw new TypeError(`QueryRecord member "${field.wire}" requires one of ${WARNING_NAMES.join(', ')}`);
        writer.writeUnsigned(index);
      }
      return;
    }
    case 'strVec': {
      if (!Array.isArray(raw)) throw new TypeError(`QueryRecord member "${field.wire}" requires a string array`);
      writer.writeArrayHeader(raw.length);
      for (const item of raw) writer.writeStr(item);
      return;
    }
    case 'unsupportedOption':
      throw new TypeError(`QueryRecord member "${field.wire}" has no TypeScript payload writer (migration consumer lane)`);
    default: {
      if ('struct' in field.kind) return writeFieldMap(writer, field.kind.struct, raw, depth);
      if (!Array.isArray(raw)) throw new TypeError(`QueryRecord member "${field.wire}" requires an array`);
      writer.writeArrayHeader(raw.length);
      for (const item of raw) writeFieldMap(writer, field.kind.vec, item, depth);
      return;
    }
  }
}

/** The canonical member-map write: declaration order, skipped members
 * omitted (the `Vec::is_empty` vecs as absent), so the header count is the
 * written-entry count. */
function writeFieldMap(writer: WireWriter, fields: readonly ReplyField[], value: unknown, depth: number): void {
  if (depth <= 0) throw decodeError('nested slice depth budget exceeded');
  if (typeof value !== 'object' || value === null) {
    throw new TypeError(`QueryRecord typed reply payload requires an object named-form value`);
  }
  const record = value as Record<string, unknown>;
  const entries: { field: ReplyField; raw: unknown }[] = [];
  for (const field of fields) {
    const present = field.wire in record;
    const raw = record[field.wire];
    const isVec = typeof field.kind === 'object' && 'vec' in field.kind;
    if (!present || raw === null || raw === undefined) {
      if (isVec) {
        // `Vec::is_empty` skip: omitted; the no-skip vecs (plan `operations`)
        // ALWAYS write, the golden's empty array `04 90`.
        if (!field.skipEmpty) entries.push({ field, raw: [] });
        continue;
      }
      if (!field.req) continue;
      throw new TypeError(`QueryRecord typed reply payload requires "${field.wire}"`);
    }
    if (isVec && field.skipEmpty === true && Array.isArray(raw) && raw.length === 0) continue;
    entries.push({ field, raw });
  }
  writer.writeMapHeader(entries.length);
  for (const { field, raw } of entries) {
    writer.writeUnsigned(field.index);
    writeMember(writer, field, raw, depth - 1);
  }
}

/** The typed reply slot: `{reply_type_id: payload}`. */
function readTypedReply(reader: StrictReader, id: number | bigint, depth: number): Record<string, unknown> {
  if (typeof id !== 'number' || !Number.isSafeInteger(id) || id < 0 || id > 7 || id === 3) {
    throw invalidIdentifier('no typed reply owns this reply_type_id');
  }
  const fields = TYPED_REPLY_FIELDS[id];
  if (fields === undefined) {
    throw decodeError(`typed reply id ${id} has no TypeScript payload reader (migration consumer lane)`);
  }
  const payload = readFieldMap(reader, fields, `typed reply ${id}`, depth - 1);
  return { typedReply: id, ...payload };
}

function writeTypedReply(writer: WireWriter, value: Record<string, unknown>, depth: number): void {
  const id = value['typedReply'];
  const fields = TYPED_REPLY_FIELDS[id as number];
  if (fields === undefined) {
    throw new TypeError(`QueryRecord typed reply value carries no implemented reply id`);
  }
  const payload: Record<string, unknown> = { ...value };
  delete payload['typedReply'];
  writer.writeMapHeader(1);
  writer.writeUnsigned(id as number);
  writeFieldMap(writer, fields, payload, depth - 1);
}

export const QUERY_RECORD_ADAPTER: WireDictAdapter = {
  typeName: 'QueryRecord',

  read(reader: StrictReader, budget: number): WireValue | Uint8Array | Record<string, unknown> {
    const marker = reader.peekByte();
    if (marker === undefined) {
      throw new WireStrictError('decode', 'QueryRecord: MessagePack input ended early');
    }
    // deserialize_any routes a bin frame to `IdBytes` (query_record.rs
    // 87-93); every other marker goes to the QueryValue visitor.
    if (marker === 0xc4 || marker === 0xc5 || marker === 0xc6) {
      return reader.readBin();
    }
    if (budget <= 0) {
      throw new WireStrictError('decode', 'QueryRecord: nested slice depth budget exceeded');
    }
    // The wire-mode record slot (`QueryRecordMapKey`): a map whose FIRST key
    // is an UNSIGNED identifier is the typed reply envelope, never a
    // `Direct(QueryValue)` map. The header is consumed here either way, so
    // the string-key case drives the `readQueryValueTree` entry loop below
    // (mirrored verbatim, header already consumed).
    if ((marker >= 0x80 && marker <= 0x8f) || marker === 0xde || marker === 0xdf) {
      const count = reader.readMapHeader();
      const keyMarker = reader.peekByte();
      if (count === 0) {
        return { entries: [] };
      }
      if (keyMarker === undefined) {
        throw new WireStrictError('decode', 'QueryRecord: MessagePack input ended early');
      }
      if (isUnsignedMarker(keyMarker)) {
        const id = readUnsignedId(reader, 'QueryRecord reply_type_id');
        const value = readTypedReply(reader, id, budget);
        if (count > 1) {
          // Rust `TypedReplyDtoVisitor`: a second envelope entry is
          // EXTERNAL_ENUM_MULTIPLE_ENTRIES (parsed before raising).
          for (let i = 1; i < count; i += 1) {
            reader.skipValue(MAX_SKIP_DEPTH, 'QueryRecord typed reply envelope');
            reader.skipValue(MAX_SKIP_DEPTH, 'QueryRecord typed reply envelope');
          }
          throw new WireStrictError('multiple-entries', 'QueryRecord: typed reply envelope must contain exactly one entry');
        }
        return value;
      }
      if (isSignedMarker(keyMarker)) {
        // `QueryRecordMapKeyVisitor::visit_i*` — EXTERNAL_ENUM_INVALID_IDENTIFIER.
        throw invalidIdentifier('a signed integer is not a record map key');
      }
      const keyIsText = (keyMarker >= 0xa0 && keyMarker <= 0xbf) || keyMarker === 0xd9
        || keyMarker === 0xda || keyMarker === 0xdb;
      const keyIsBin = keyMarker === 0xc4 || keyMarker === 0xc5 || keyMarker === 0xc6;
      if (keyIsText || keyIsBin) {
        return readDirectRecordEntries(reader, count, budget);
      }
      if (isArrayMarker(keyMarker) || keyMarker === 0xc7 || keyMarker === 0xc8 || keyMarker === 0xc9) {
        throw new WireStrictError('decode', 'QueryRecord: container map key is not a record');
      }
      // nil / bool / float at the map-key site (visit_unit / visit_bool /
      // visit_f* of `QueryRecordMapKeyVisitor`).
      throw new WireStrictError('invalid-shape', 'QueryRecord: map key is not a string data key or unsigned reply identifier');
    }
    const value = readQueryValueTree(reader, budget);
    // QueryRecord's visit_f64 explicitly refuses non-finite top-level floats
    // (query_record.rs:117-120). QueryValue nested inside containers keeps its
    // own serde visitor semantics; only this deserialize_any root value is gated.
    if (typeof value === 'object' && value !== null && 'f64' in value
      && typeof value.f64 === 'number' && !Number.isFinite(value.f64)) {
      throw new WireStrictError('decode', 'non-finite float in QueryRecord');
    }
    return value;
  },

  write(writer: WireWriter, value: unknown, budget: number): void {
    if (value instanceof Uint8Array) {
      // `IdBytes`: serialize_bytes (query_record.rs 63-65); the canonical
      // bin form of `writer.writeValue`.
      writer.writeValue(value);
      return;
    }
    if (budget <= 0) {
      throw new WireStrictError('decode', 'QueryRecord: nested slice depth budget exceeded');
    }
    if (typeof value === 'object' && value !== null && 'typedReply' in (value as Record<string, unknown>)) {
      writeTypedReply(writer, value as Record<string, unknown>, budget);
      return;
    }
    writeQueryValueTree(writer, value, budget);
  },
};
