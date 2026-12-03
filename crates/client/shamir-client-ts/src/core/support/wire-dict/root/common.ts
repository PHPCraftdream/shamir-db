import { UnsupportedRootVariantError, WireStrictError } from '../primitives/errors.js';
import { StrictReader, readExternalEnum, MAX_SKIP_DEPTH, type ExternalEnumVariant } from '../primitives/reader.js';
import { writeScalar, type ScalarType } from '../primitives/scalars.js';
import { WireWriter } from '../primitives/writer.js';
import type { RootPayloadEncoders, RootPayloadReaders } from './payload.js';

export type RootName = 'DbRequest' | 'DbResponse';

export interface RootVariantEntry {
  readonly id: number;
  readonly unit: boolean;
  readonly rust: string;
}

export type RootVariantTable = Readonly<Record<string, RootVariantEntry>>;

/**
 * Terminal field type tags of the generated payload tables — the same closed
 * list the generator defines (`TERMINAL_TYPE_TAGS` in `ids/generate-ids.ts`).
 * `bytes` is the serde_bytes bin form of `Vec<u8>`. A member whose `type`
 * names none of these tags carries a nested slice type (see `./nested.ts`
 * and the generated `ids/generated/nested.gen.ts` tables).
 */
export type TerminalFieldType =
  | 'u8'
  | 'u16'
  | 'u32'
  | 'u64'
  | 'i8'
  | 'i16'
  | 'i32'
  | 'i64'
  | 'f64'
  | 'bool'
  | 'string'
  | 'bytes'
  | 'string-array'
  // Round C4d: the fixed-length BYTE array member (`[u8; N]`, pinned `len`):
  // a msgpack ARRAY of N unsigned 0..255 integers, NOT a bin frame (the
  // `SchemaMigrationPredecessor` checksum goldens,
  // `schema_migration_admin_op_tests.rs` `PLAN_NUMERIC` lines 191-199 and
  // `NAMED_APPLY` lines 133-135: `dc 00 20` + 32 bytes).
  | 'byte-array';

export interface RootStructField {
  readonly index: number;
  readonly wire: string;
  /** A terminal type tag or the name of a nested slice type. */
  readonly type: string;
  /**
   * Pinned fixed length of a `[String; N]` member (round C4c-1, the
   * `ResourceRef` Store/Table members): the read count and the write count
   * must equal it exactly.
   */
  readonly len?: number;
  /** True for `Option<T>` members: `None` decodes as `null`, encodes as nil. */
  readonly option: boolean;
  /**
   * Round grammar: true for the pinned DOUBLE-OPTION member
   * (`Option<Option<u64>>` with `deserialize_double_option`): the key ABSENT
   * in the named form is the outer `None` (no `dv` is emitted), the key
   * `null` is `Some(None)` (wire nil), the key's number is `Some(Some(v))`.
   */
  readonly double?: true;
  /** True for `Vec` of a nested slice type. */
  readonly vec?: true;
  /** Pinned Rust `default` value (the decode result when the member is absent). */
  readonly dv?: unknown;
  /** Serde facts as `[name]` or `[name, value]` pairs (e.g. `['with', 'serde_bytes']`). */
  readonly serde: readonly (readonly [name: string] | readonly [name: string, value: string])[];
}

/** Generated payload field tables: wire variant name → fields in declaration order. */
export type RootPayloadFieldTables = Readonly<Record<string, readonly RootStructField[]>>;

/** The msgpack nil marker, shared with the payload engine (`./payload.ts`). */
export const NIL = 0xc0;
const MAX_SAFE_BIGINT = BigInt(Number.MAX_SAFE_INTEGER);

/** Declared integer ranges, as bigint bounds (decode-side range parity). */
const INT_BOUNDS: Readonly<Record<string, readonly [bigint, bigint]>> = Object.freeze({
  u8: [0n, 0xffn],
  u16: [0n, 0xffffn],
  u32: [0n, 0xffff_ffffn],
  u64: [0n, 0xffff_ffff_ffff_ffffn],
  i8: [-0x80n, 0x7fn],
  i16: [-0x8000n, 0x7fffn],
  i32: [-0x8000_0000n, 0x7fff_ffffn],
  i64: [-0x8000_0000_0000_0000n, 0x7fff_ffff_ffff_ffffn],
});

/** Narrow an integer to `number` when it fits the safe range, else `bigint`.
 * Exported for the hand-written adapters (round C4e `FilterValue::Int` uses
 * the same number-or-bigint semantics as the generated tables). */
export function normalizeInt(value: bigint): number | bigint {
  return value <= MAX_SAFE_BIGINT && value >= -MAX_SAFE_BIGINT ? Number(value) : value;
}

/** One typed terminal value read: no coercion, every mismatch is `decode`. */
export function readTerminalValue(reader: StrictReader, field: RootStructField): unknown {
  if (field.type === 'bool') {
    return reader.readBool();
  }
  if (field.type === 'string') {
    return reader.readStr();
  }
  if (field.type === 'bytes') {
    return reader.readBin();
  }
  if (field.type === 'f64') {
    // Round C4c-1: the float64 marker only, exactly what the strict reader's
    // `readF64` accepts (pinned by the NumDto/SelectExprValue Float goldens
    // of `converted/read_side/untagged/`).
    return reader.readF64();
  }
  if (field.type === 'string-array') {
    const count = reader.readArrayHeader();
    if (field.len !== undefined && count !== field.len) {
      // serde's `[String; N]` derive rejects a wrong element count as an
      // invalid-length error — the `decode` class.
      throw new WireStrictError('decode', `field "${field.wire}" must carry exactly ${field.len} strings, got ${count}`);
    }
    const items: string[] = [];
    for (let i = 0; i < count; i += 1) {
      items.push(reader.readStr());
    }
    return items;
  }
  if (field.type === 'u64-string') {
    // Round grammar: the pinned `Vec<(u64, String)>` tuple-pair element
    // (`converted/batch_side/small_ops/interner_delta_tests.rs` ONE_ENTRY
    // line 9: a msgpack array of 2-element arrays). A pair of the wrong
    // length is the `decode` class (oracle line 91: a 1-element pair).
    const count = reader.readArrayHeader();
    if (count !== 2) {
      throw new WireStrictError('decode', `field "${field.wire}" tuple pair must carry exactly 2 elements, got ${count}`);
    }
    const value = reader.readU64();
    if (value < 0n || value > 0xffff_ffff_ffff_ffffn) {
      throw new WireStrictError('decode', `field "${field.wire}" value ${value} out of range for u64`);
    }
    return [normalizeInt(value), reader.readStr()];
  }
  if (field.type === 'byte-array') {
    // Round C4d: a msgpack ARRAY of N unsigned 0..255 integers (see the
    // type doc). serde's `[u8; N]` derive rejects a wrong element count as
    // an invalid-length error and an out-of-range byte as an invalid-value
    // error — both the `decode` class.
    if (field.len === undefined) {
      throw new TypeError(`field "${field.wire}" is a byte-array without a pinned length`);
    }
    const count = reader.readArrayHeader();
    if (count !== field.len) {
      throw new WireStrictError('decode', `field "${field.wire}" must carry exactly ${field.len} bytes, got ${count}`);
    }
    const out = new Uint8Array(field.len);
    for (let i = 0; i < field.len; i += 1) {
      const byte = reader.readU64();
      if (byte < 0n || byte > 0xffn) {
        throw new WireStrictError('decode', `field "${field.wire}" byte ${i} out of the unsigned byte range`);
      }
      out[i] = Number(byte);
    }
    return out;
  }
  const bounds = INT_BOUNDS[field.type];
  if (bounds === undefined) {
    throw new TypeError(`root codec slice does not support field type ${String(field.type)}`);
  }
  const [min, max] = bounds;
  const value = field.type.startsWith('u') ? reader.readU64() : reader.readI64();
  if (value < min || value > max) {
    throw new WireStrictError('decode', `field "${field.wire}" value ${value} out of range for ${field.type}`);
  }
  return normalizeInt(value);
}

// A lone UTF-16 surrogate would be silently replaced by U+FFFD in the UTF-8
// encoding: reject it instead (the strict reader rejects malformed UTF-8).
const LONE_SURROGATE = /[\uD800-\uDBFF](?![\uDC00-\uDFFF])|(?<![\uD800-\uDBFF])[\uDC00-\uDFFF]/;

function requireWellFormedString(value: string, wire: string): void {
  if (LONE_SURROGATE.test(value)) {
    throw new TypeError(`struct field "${wire}" must be a well-formed string (no lone surrogate)`);
  }
}

export function writeTerminalValue(writer: WireWriter, field: RootStructField, raw: unknown): void {
  switch (field.type) {
    case 'bool':
      if (typeof raw !== 'boolean') {
        throw new TypeError(`struct field "${field.wire}" requires an exact boolean`);
      }
      writer.writeBool(raw);
      return;
    case 'string':
      if (typeof raw !== 'string') {
        throw new TypeError(`struct field "${field.wire}" requires a string`);
      }
      requireWellFormedString(raw, field.wire);
      writer.writeStr(raw);
      return;
    case 'bytes':
      if (!(raw instanceof Uint8Array)) {
        throw new TypeError(`struct field "${field.wire}" requires a Uint8Array`);
      }
      writer.writeBin(raw);
      return;
    case 'string-array': {
      if (!Array.isArray(raw) || raw.some((item) => typeof item !== 'string')) {
        throw new TypeError(`struct field "${field.wire}" requires an array of strings`);
      }
      if (field.len !== undefined && raw.length !== field.len) {
        throw new TypeError(`struct field "${field.wire}" requires exactly ${field.len} strings`);
      }
      writer.writeArrayHeader(raw.length);
      for (const item of raw) {
        requireWellFormedString(item, field.wire);
        writer.writeStr(item);
      }
      return;
    }
    case 'u64-string': {
      // Round grammar: the pinned `Vec<(u64, String)>` tuple-pair element —
      // exactly one `[bigint-or-number, string]` pair per entry (oracle
      // ONE_ENTRY, interner_delta_tests.rs line 9).
      if (!Array.isArray(raw) || raw.length !== 2 || typeof raw[1] !== 'string') {
        throw new TypeError(`struct field "${field.wire}" requires a [bigint-or-number, string] pair`);
      }
      if (typeof raw[0] !== 'number' && typeof raw[0] !== 'bigint') {
        throw new TypeError(`struct field "${field.wire}" requires a [bigint-or-number, string] pair`);
      }
      writer.writeArrayHeader(2);
      writeScalar(writer, 'u64', raw[0]);
      requireWellFormedString(raw[1], field.wire);
      writer.writeStr(raw[1]);
      return;
    }
    case 'byte-array': {
      // Round C4d: a msgpack ARRAY of N unsigned 0..255 integers (see the
      // type doc); the pinned `len` is mandatory on the write side too.
      if (field.len === undefined) {
        throw new TypeError(`struct field "${field.wire}" is a byte-array without a pinned length`);
      }
      if (!(raw instanceof Uint8Array)) {
        throw new TypeError(`struct field "${field.wire}" requires a Uint8Array`);
      }
      if (raw.length !== field.len) {
        throw new TypeError(`struct field "${field.wire}" requires exactly ${field.len} bytes`);
      }
      writer.writeArrayHeader(field.len);
      for (const byte of raw) {
        writer.writeUnsigned(byte);
      }
      return;
    }
    default:
      if (typeof raw !== 'number' && typeof raw !== 'bigint') {
        throw new TypeError(`struct field "${field.wire}" requires a number or bigint`);
      }
      writeScalar(writer, field.type as ScalarType, raw);
  }
}

const UNSUPPORTED_MARKER = Symbol('unsupported-root-variant');

function unsupportedPayload(reader: StrictReader, wire: string): Record<string, unknown> {
  const marker = reader.peekByte();
  if (marker !== undefined && ((marker >= 0x90 && marker <= 0x9f) || marker === 0xdc || marker === 0xdd)) {
    reader.readStructHeader();
  }
  const count = reader.readMapHeader();
  for (let i = 0; i < count; i += 1) {
    reader.skipValue(MAX_SKIP_DEPTH, wire);
    reader.skipValue(MAX_SKIP_DEPTH, wire);
  }
  return { [UNSUPPORTED_MARKER]: wire } as Record<string, unknown>;
}

export function decodeRootValue(
  root: RootName,
  table: RootVariantTable,
  payloadReaders: RootPayloadReaders,
  tag: string,
  bytes: Uint8Array,
): Record<string, unknown> {
  const idToWire = new Map<number, string>();
  const variants: ExternalEnumVariant<Record<string, unknown>>[] = [];
  for (const [wire, entry] of Object.entries(table)) {
    idToWire.set(entry.id, wire);
    if (entry.unit) {
      variants.push({ id: entry.id, unit: true });
    } else {
      const payload = payloadReaders[wire];
      variants.push({
        id: entry.id,
        unit: false,
        readPayload: payload === undefined ? (reader) => unsupportedPayload(reader, wire) : payload,
      });
    }
  }
  const reader = new StrictReader(bytes);
  const decoded = readExternalEnum(reader, variants, root);
  reader.finish();
  const wire = idToWire.get(decoded.id);
  if (wire === undefined) {
    throw new WireStrictError('invalid-identifier', 'no wire variant owns this identifier');
  }
  const value = decoded.value as Record<string, unknown> | undefined;
  if (value !== undefined && UNSUPPORTED_MARKER in value) {
    throw new UnsupportedRootVariantError(root, wire);
  }
  return { [tag]: wire, ...(value ?? {}) };
}

export function encodeRootValue(
  root: RootName,
  table: RootVariantTable,
  payloadEncoders: RootPayloadEncoders,
  tag: string,
  value: Record<string, unknown>,
): Uint8Array {
  if (typeof value !== 'object' || value === null) {
    throw new TypeError(`${root} named-form value must be an object`);
  }
  const name = value[tag];
  if (typeof name !== 'string') {
    throw new TypeError(`${root} named-form value must carry the "${tag}" tag as a string`);
  }
  const entry = table[name];
  if (entry === undefined) {
    throw new UnsupportedRootVariantError(root, name);
  }
  const writer = new WireWriter();
  if (entry.unit) {
    if (Object.keys(value).length !== 1) {
      throw new WireStrictError('invalid-shape', `unit variant "${name}" carries no payload fields`);
    }
    writer.writeUnsigned(entry.id);
    return writer.finish();
  }
  const encodePayload = payloadEncoders[name];
  if (encodePayload === undefined) {
    throw new UnsupportedRootVariantError(root, name);
  }
  writer.writeMapHeader(1);
  writer.writeUnsigned(entry.id);
  const payload: Record<string, unknown> = { ...value };
  delete payload[tag];
  encodePayload(writer, payload);
  return writer.finish();
}
