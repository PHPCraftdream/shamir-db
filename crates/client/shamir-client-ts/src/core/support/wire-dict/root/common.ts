import { UnsupportedRootVariantError, WireStrictError } from '../errors.js';
import { StrictReader, readExternalEnum, type ExternalEnumVariant } from '../reader.js';
import { writeScalar, type ScalarType } from '../scalars.js';
import { WireWriter } from '../writer.js';

export type RootName = 'DbRequest' | 'DbResponse';

export interface RootVariantEntry {
  readonly id: number;
  readonly unit: boolean;
  readonly rust: string;
}

export type RootVariantTable = Readonly<Record<string, RootVariantEntry>>;

export interface RootStructField {
  readonly index: number;
  readonly wire: string;
  readonly type: ScalarType;
}

export type RootPayloadReader = (reader: StrictReader) => Record<string, unknown>;
export type RootPayloadEncoder = (writer: WireWriter, value: Record<string, unknown>) => void;
export type RootPayloadReaders = Readonly<Record<string, RootPayloadReader>>;
export type RootPayloadEncoders = Readonly<Record<string, RootPayloadEncoder>>;

function readScalarValue(reader: StrictReader, type: ScalarType): unknown {
  if (type === 'bool') {
    return reader.readBool();
  }
  if (type === 'u8' || type === 'u16' || type === 'u32' || type === 'u64') {
    const value = reader.readU64();
    return value <= BigInt(Number.MAX_SAFE_INTEGER) ? Number(value) : value;
  }
  throw new TypeError(`root codec slice does not support scalar type ${type}`);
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
    values.set(key, readScalarValue(reader, field.type));
  }
  const out: Record<string, unknown> = {};
  for (const field of fields) {
    if (!seen.has(field.index)) {
      throw new WireStrictError('decode', `missing struct field "${field.wire}" at index ${field.index}`);
    }
    out[field.wire] = values.get(field.index);
  }
  return out;
}

export function writeStructPayload(writer: WireWriter, fields: readonly RootStructField[], value: Record<string, unknown>): void {
  for (const field of fields) {
    if (!(field.wire in value)) {
      throw new WireStrictError('invalid-shape', `named-form value is missing struct field "${field.wire}"`);
    }
  }
  const declared = new Set(fields.map((field) => field.wire));
  for (const key of Object.keys(value)) {
    if (!declared.has(key)) {
      throw new WireStrictError('invalid-shape', `named-form value has undeclared struct field "${key}"`);
    }
  }
  writer.writeMapHeader(fields.length);
  for (const field of fields) {
    writer.writeUnsigned(field.index);
    const raw = value[field.wire];
    if (typeof raw !== 'number' && typeof raw !== 'bigint' && typeof raw !== 'boolean') {
      throw new TypeError(`struct field "${field.wire}" requires a number, bigint or boolean`);
    }
    writeScalar(writer, field.type, raw);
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
