/**
 * The `BatchRequest` adapter (round C4m, task #2030): the shared payload of
 * the `DbRequest::Execute` / `DbRequest::TxExecute` root variants and the
 * recursive component of `SubBatchOp` / `ForEachOp` / `DeliverMode::Batch`
 * (`crates/query/shamir-query-types/src/ops/batch/req/batch_request.rs`),
 * pinned by the converted oracles `converted/roots_side/
 * execute_oracle_tests.rs` (FRAME A/B/C, `frame_c_numeric` 590-617) and
 * `converted/roots_side/request_tests.rs` 620-748 (the nested TxExecute
 * goldens: `INNER_BATCH_NUMERIC`, `TX_EXECUTE_NESTED_NUMERIC`).
 *
 * Numeric wire rule — a member-id keyed map over the declaration order
 * `0=id, 1=name, 2=transactional, 3=isolation, 4=durability,
 * 5=index_visibility, 6=visibility_wait, 7=queries, 8=return_all,
 * 9=return_only, 10=limits, 11=interner_epochs, 12=result_encoding`
 * (`deny_unknown_fields`): ids 0, 2, 7, 8, 10, 12 are ALWAYS written (no
 * skip attribute), 1/3/4/5/6/9 skip a `None` and 11 skips an empty map;
 * `queries` is the string-alias map of `QueryEntry` values (`capped_string_map`
 * is bytes-neutral) and `result_encoding` is the bare unit-enum id (`name`=0).
 * An absent member decodes through its pinned Rust `default` (transactional
 * false, return_all true, limits `BatchLimits::default()`, interner_epochs
 * `{}`, result_encoding `name`, the options `null`); `id` and `queries` have
 * NO default — a missing member is the `decode` class.
 *
 * Named-form TS value: `{ id, name, transactional, isolation, durability,
 * index_visibility, visibility_wait, queries, return_all, return_only,
 * limits, interner_epochs, result_encoding }`. The cycle
 * `BatchRequest → QueryEntry → BatchOp → SubBatchOp/ForEachOp → BatchRequest`
 * is bounded by the shared slice depth budget, decremented at the
 * `batch` back edge (`SubBatchOp` / `ForEachOp` adapters); this adapter
 * passes the budget on unchanged.
 */

import { WireStrictError } from '../../primitives/errors.js';
import { type StrictReader } from '../../primitives/reader.js';
import { type WireWriter } from '../../primitives/writer.js';
import { normalizeInt } from '../../root/common.js';
import { sliceCodec } from '../slice-codec.js';
import type { WireDictAdapter } from '../adapter.js';

const U64_MAX = 0xffff_ffff_ffff_ffffn;

/** The pinned `BatchLimits::default()` named form (the ten default fns of
 * `batch_limits.rs`, pinned byte for byte by `LIMITS_NUMERIC` 41 B /
 * `LIMITS_NAMED` 195 B, execute_oracle_tests.rs 207-220). */
const DEFAULT_LIMITS: Readonly<Record<string, number>> = Object.freeze({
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

const FIELDS = [
  'id', 'name', 'transactional', 'isolation', 'durability', 'index_visibility',
  'visibility_wait', 'queries', 'return_all', 'return_only', 'limits',
  'interner_epochs', 'result_encoding',
] as const;

function decodeError(message: string): WireStrictError {
  return new WireStrictError('decode', `BatchRequest: ${message}`);
}

function readWireStructHeader(reader: StrictReader): number {
  try {
    return reader.readStructHeader();
  } catch (error) {
    if (error instanceof WireStrictError && error.kind === 'invalid-shape') {
      throw decodeError('wire struct must be a keyed map, not a scalar');
    }
    throw error;
  }
}

function isNone(raw: unknown): boolean {
  return raw === null || raw === undefined;
}

/** `Option`-wrapped unit-enum member: nil = None, else the slice enum value. */
function readOptionEnum(reader: StrictReader, type: string, budget: number): unknown {
  if (reader.peekByte() === 0xc0) {
    reader.readNil();
    return null;
  }
  return sliceCodec().read(reader, type, budget);
}

function readStringMap(reader: StrictReader, readValue: (entry: StrictReader) => unknown): Record<string, unknown> {
  const count = reader.readMapHeader();
  const out: Record<string, unknown> = {};
  for (let i = 0; i < count; i += 1) {
    out[reader.readStr()] = readValue(reader);
  }
  return out;
}

function writeStringMap(writer: WireWriter, value: unknown, what: string, writeValue: (valueWriter: WireWriter, item: unknown) => void): void {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) {
    throw new TypeError(`BatchRequest ${what} requires an object map`);
  }
  const record = value as Record<string, unknown>;
  writer.writeMapHeader(Object.keys(record).length);
  for (const key of Object.keys(record)) {
    writer.writeStr(key);
    writeValue(writer, record[key]);
  }
}

/** A plain `Option<Vec<String>>` member: nil = None, else a string array. */
function readOptionStringArray(reader: StrictReader): string[] | null {
  if (reader.peekByte() === 0xc0) {
    reader.readNil();
    return null;
  }
  const count = reader.readArrayHeader();
  const items: string[] = [];
  for (let i = 0; i < count; i += 1) items.push(reader.readStr());
  return items;
}

function checkU64(raw: unknown, name: string): number | bigint {
  if (typeof raw === 'number') {
    if (!Number.isSafeInteger(raw) || raw < 0) {
      throw new TypeError(`BatchRequest ${name} requires a non-negative safe integer or bigint`);
    }
    return BigInt(raw);
  }
  if (typeof raw === 'bigint') {
    if (raw < 0n || raw > U64_MAX) {
      throw new TypeError(`BatchRequest ${name} must fit an unsigned 64-bit integer`);
    }
    return raw;
  }
  throw new TypeError(`BatchRequest ${name} requires a number or bigint`);
}

export const BATCH_REQUEST_ADAPTER: WireDictAdapter = {
  typeName: 'BatchRequest',

  read(reader: StrictReader, budget: number): unknown {
    if (budget <= 0) throw decodeError('nested slice depth budget exceeded');
    const count = readWireStructHeader(reader);
    const seen = new Set<number>();
    const values = new Map<number, unknown>();
    for (let entry = 0; entry < count; entry += 1) {
      const id = reader.readIdentifier('BatchRequest member id');
      if (typeof id !== 'number' || !Number.isSafeInteger(id) || id < 0 || id >= 13) {
        // `deny_unknown_fields`: an unknown member id is the `decode` class.
        throw decodeError(`denies the unknown member index ${String(id)}`);
      }
      if (seen.has(id)) throw decodeError(`duplicate member index ${id}`);
      seen.add(id);
      switch (id) {
        case 0:
          values.set(id, sliceCodec().read(reader, 'QueryValue', budget));
          break;
        case 1:
          values.set(id, reader.peekByte() === 0xc0 ? (reader.readNil(), null) : reader.readStr());
          break;
        case 2:
          values.set(id, reader.readBool());
          break;
        case 3:
          values.set(id, readOptionEnum(reader, 'IsolationLevel', budget));
          break;
        case 4:
          values.set(id, readOptionEnum(reader, 'RequestDurability', budget));
          break;
        case 5:
          values.set(id, readOptionEnum(reader, 'IndexVisibility', budget));
          break;
        case 6:
          values.set(id, readOptionEnum(reader, 'VisibilityWait', budget));
          break;
        case 7:
          values.set(id, readStringMap(reader, (entryReader) => sliceCodec().read(entryReader, 'QueryEntry', budget)));
          break;
        case 8:
          values.set(id, reader.readBool());
          break;
        case 9:
          values.set(id, readOptionStringArray(reader));
          break;
        case 10:
          values.set(id, sliceCodec().read(reader, 'BatchLimits', budget));
          break;
        case 11:
          values.set(id, readStringMap(reader, (entryReader) => {
            const value = reader.readU64();
            if (value < 0n || value > U64_MAX) throw decodeError(`interner_epochs value ${value} out of range for u64`);
            return normalizeInt(value);
          }));
          break;
        default:
          values.set(id, sliceCodec().read(reader, 'ResultEncoding', budget));
          break;
      }
    }
    if (!seen.has(0) || !seen.has(7)) {
      // serde `missing_field` on `id` / `queries` — no Rust default exists.
      throw decodeError('missing required member (id / queries)');
    }
    return {
      id: values.get(0),
      name: values.get(1) ?? null,
      transactional: values.get(2) ?? false,
      isolation: values.get(3) ?? null,
      durability: values.get(4) ?? null,
      index_visibility: values.get(5) ?? null,
      visibility_wait: values.get(6) ?? null,
      queries: values.get(7),
      return_all: values.get(8) ?? true,
      return_only: values.get(9) ?? null,
      limits: values.get(10) ?? { ...DEFAULT_LIMITS },
      interner_epochs: values.get(11) ?? {},
      result_encoding: values.get(12) ?? 'name',
    };
  },

  write(writer: WireWriter, value: unknown, budget: number): void {
    if (budget <= 0) throw decodeError('nested slice depth budget exceeded');
    if (typeof value !== 'object' || value === null || Array.isArray(value)) {
      throw new TypeError('BatchRequest requires an object named-form value');
    }
    const record = value as Record<string, unknown>;
    for (const key of Object.keys(record)) {
      if (!(FIELDS as readonly string[]).includes(key)) {
        throw new TypeError(`BatchRequest named-form value has undeclared field "${key}"`);
      }
    }
    if (record['id'] === undefined) throw new TypeError('BatchRequest named-form value requires "id"');
    if (record['queries'] === undefined) throw new TypeError('BatchRequest named-form value requires "queries"');
    const entries: { index: number; write: () => void }[] = [];
    entries.push({ index: 0, write: () => sliceCodec().write(writer, 'QueryValue', record['id'], budget) });
    if (!isNone(record['name'])) entries.push({ index: 1, write: () => writer.writeStr(record['name'] as string) });
    entries.push({ index: 2, write: () => writer.writeBool(record['transactional'] === true) });
    if (!isNone(record['isolation'])) {
      entries.push({ index: 3, write: () => sliceCodec().write(writer, 'IsolationLevel', record['isolation'], budget) });
    }
    if (!isNone(record['durability'])) {
      entries.push({ index: 4, write: () => sliceCodec().write(writer, 'RequestDurability', record['durability'], budget) });
    }
    if (!isNone(record['index_visibility'])) {
      entries.push({ index: 5, write: () => sliceCodec().write(writer, 'IndexVisibility', record['index_visibility'], budget) });
    }
    if (!isNone(record['visibility_wait'])) {
      entries.push({ index: 6, write: () => sliceCodec().write(writer, 'VisibilityWait', record['visibility_wait'], budget) });
    }
    entries.push({
      index: 7,
      write: () => writeStringMap(writer, record['queries'], 'queries', (valueWriter, item) =>
        sliceCodec().write(valueWriter, 'QueryEntry', item, budget)),
    });
    entries.push({ index: 8, write: () => writer.writeBool(record['return_all'] === true) });
    if (!isNone(record['return_only'])) {
      const only = record['return_only'];
      if (!Array.isArray(only) || only.some((item) => typeof item !== 'string')) {
        throw new TypeError('BatchRequest return_only requires an array of strings or null');
      }
      entries.push({
        index: 9,
        write: () => {
          writer.writeArrayHeader((only as string[]).length);
          for (const item of only as string[]) writer.writeStr(item);
        },
      });
    }
    const limits = record['limits'] ?? { ...DEFAULT_LIMITS };
    entries.push({ index: 10, write: () => sliceCodec().write(writer, 'BatchLimits', limits, budget) });
    const epochs = record['interner_epochs'] ?? {};
    if (typeof epochs === 'object' && epochs !== null && Object.keys(epochs).length > 0) {
      entries.push({
        index: 11,
        write: () => writeStringMap(writer, epochs, 'interner_epochs', (valueWriter, item) =>
          valueWriter.writeUnsigned(checkU64(item, 'interner_epochs'))),
      });
    }
    entries.push({ index: 12, write: () => sliceCodec().write(writer, 'ResultEncoding', record['result_encoding'] ?? 'name', budget) });
    writer.writeMapHeader(entries.length);
    for (const { index, write } of entries) {
      writer.writeUnsigned(index);
      write();
    }
  },
};
