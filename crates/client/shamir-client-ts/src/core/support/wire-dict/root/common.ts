import { UnsupportedRootVariantError, WireStrictError } from '../errors.js';
import { StrictReader, readExternalEnum, type ExternalEnumVariant } from '../reader.js';
import { writeScalar } from '../scalars.js';
import { WireWriter } from '../writer.js';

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
 * `bytes` is the serde_bytes bin form of `Vec<u8>`.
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
  | 'bool'
  | 'string'
  | 'bytes'
  | 'string-array';

export interface RootStructField {
  readonly index: number;
  readonly wire: string;
  readonly type: TerminalFieldType;
  /** True for `Option<T>` members: `None` decodes as `null`, encodes as nil. */
  readonly option: boolean;
  /** Serde facts as `[name]` or `[name, value]` pairs (e.g. `['with', 'serde_bytes']`). */
  readonly serde: readonly (readonly [name: string] | readonly [name: string, value: string])[];
}

/** Generated payload field tables: wire variant name → fields in declaration order. */
export type RootPayloadFieldTables = Readonly<Record<string, readonly RootStructField[]>>;

export type RootPayloadReader = (reader: StrictReader) => Record<string, unknown>;
export type RootPayloadEncoder = (writer: WireWriter, value: Record<string, unknown>) => void;
export type RootPayloadReaders = Readonly<Record<string, RootPayloadReader>>;
export type RootPayloadEncoders = Readonly<Record<string, RootPayloadEncoder>>;

const NIL = 0xc0;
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

/** Narrow an integer to `number` when it fits the safe range, else `bigint`. */
function normalizeInt(value: bigint): number | bigint {
  return value <= MAX_SAFE_BIGINT && value >= -MAX_SAFE_BIGINT ? Number(value) : value;
}

/** One typed terminal value read: no coercion, every mismatch is `decode`. */
function readTerminalValue(reader: StrictReader, field: RootStructField): unknown {
  if (field.type === 'bool') {
    return reader.readBool();
  }
  if (field.type === 'string') {
    return reader.readStr();
  }
  if (field.type === 'bytes') {
    return reader.readBin();
  }
  if (field.type === 'string-array') {
    const count = reader.readArrayHeader();
    const items: string[] = [];
    for (let i = 0; i < count; i += 1) {
      items.push(reader.readStr());
    }
    return items;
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

/** Read one field value: an option may be nil (`null`), a required member may not. */
function readFieldValue(reader: StrictReader, field: RootStructField): unknown {
  if (field.option && reader.peekByte() === NIL) {
    reader.readNil();
    return null;
  }
  return readTerminalValue(reader, field);
}

export function readStructPayload(reader: StrictReader, fields: readonly RootStructField[]): Record<string, unknown> {
  const count = reader.readStructHeader();
  const seen = new Set<number>();
  const values = new Map<number, unknown>();
  for (let i = 0; i < count; i += 1) {
    const key = reader.readIdentifier();
    // Rust parity: a derived struct without `deny_unknown_fields` ignores an
    // unsigned member no field owns (its value is still fully parsed).
    const field = typeof key === 'number' ? fields.find((candidate) => candidate.index === key) : undefined;
    if (typeof key !== 'number' || field === undefined) {
      reader.skipValue();
      continue;
    }
    // A repeated member is serde's `duplicate_field`, a `decode` error.
    if (seen.has(key)) {
      throw new WireStrictError('decode', `duplicate struct field index ${key}`);
    }
    seen.add(key);
    values.set(key, readFieldValue(reader, field));
  }
  const out: Record<string, unknown> = {};
  for (const field of fields) {
    if (!seen.has(field.index)) {
      // serde's derive resolves an ABSENT member through `missing_field`,
      // which succeeds only for `Option<T>` (yielding `None`, decoded here as
      // `null`) and is `missing field` — a `decode` error — for anything else.
      if (field.option) {
        out[field.wire] = null;
        continue;
      }
      throw new WireStrictError('decode', `missing struct field "${field.wire}" at index ${field.index}`);
    }
    out[field.wire] = values.get(field.index);
  }
  return out;
}

// A lone UTF-16 surrogate would be silently replaced by U+FFFD in the UTF-8
// encoding: reject it instead (the strict reader rejects malformed UTF-8).
const LONE_SURROGATE = /[\uD800-\uDBFF](?![\uDC00-\uDFFF])|(?<![\uD800-\uDBFF])[\uDC00-\uDFFF]/;

function requireWellFormedString(value: string, wire: string): void {
  if (LONE_SURROGATE.test(value)) {
    throw new TypeError(`struct field "${wire}" must be a well-formed string (no lone surrogate)`);
  }
}

function writeTerminalValue(writer: WireWriter, field: RootStructField, raw: unknown): void {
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
      writer.writeArrayHeader(raw.length);
      for (const item of raw) {
        requireWellFormedString(item, field.wire);
        writer.writeStr(item);
      }
      return;
    }
    default:
      if (typeof raw !== 'number' && typeof raw !== 'bigint') {
        throw new TypeError(`struct field "${field.wire}" requires a number or bigint`);
      }
      writeScalar(writer, field.type, raw);
  }
}

export function writeStructPayload(writer: WireWriter, fields: readonly RootStructField[], value: Record<string, unknown>): void {
  const declared = new Set(fields.map((field) => field.wire));
  for (const key of Object.keys(value)) {
    if (!declared.has(key)) {
      throw new WireStrictError('invalid-shape', `named-form value has undeclared struct field "${key}"`);
    }
  }
  writer.writeMapHeader(fields.length);
  for (const field of fields) {
    const present = field.wire in value;
    if (!present && !field.option) {
      throw new WireStrictError('invalid-shape', `named-form value is missing struct field "${field.wire}"`);
    }
    writer.writeUnsigned(field.index);
    const raw = value[field.wire];
    // Only an `Option<T>` member absent from the value or explicitly
    // null/undefined is `None` and serializes as nil; a required member with
    // null/undefined flows to its typed writer and is rejected there.
    if ((!present && field.option) || (field.option && (raw === null || raw === undefined))) {
      writer.writeNil();
      continue;
    }
    writeTerminalValue(writer, field, raw);
  }
}

/** Build the payload readers of a root from its generated field tables. */
export function payloadReadersFromTables(tables: RootPayloadFieldTables): RootPayloadReaders {
  const readers: Record<string, RootPayloadReader> = {};
  for (const [wire, fields] of Object.entries(tables)) {
    readers[wire] = (reader: StrictReader) => readStructPayload(reader, fields);
  }
  return readers;
}

/** Build the payload encoders of a root from its generated field tables. */
export function payloadEncodersFromTables(tables: RootPayloadFieldTables): RootPayloadEncoders {
  const encoders: Record<string, RootPayloadEncoder> = {};
  for (const [wire, fields] of Object.entries(tables)) {
    encoders[wire] = (writer: WireWriter, value: Record<string, unknown>) => writeStructPayload(writer, fields, value);
  }
  return encoders;
}

const UNSUPPORTED_MARKER = Symbol('unsupported-root-variant');

function unsupportedPayload(reader: StrictReader, wire: string): Record<string, unknown> {
  const marker = reader.peekByte();
  if (marker !== undefined && ((marker >= 0x90 && marker <= 0x9f) || marker === 0xdc || marker === 0xdd)) {
    reader.readStructHeader();
  }
  const count = reader.readMapHeader();
  for (let i = 0; i < count; i += 1) {
    reader.skipValue();
    reader.skipValue();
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
  const decoded = readExternalEnum(reader, variants);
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
