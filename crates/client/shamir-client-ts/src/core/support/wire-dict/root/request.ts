import { DB_REQUEST_IDS, DB_REQUEST_PAYLOAD_ENUMS, DB_REQUEST_PAYLOAD_FIELDS } from '../ids/generated/ids.gen.js';
import {
  decodeRootValue,
  encodeRootValue,
  type RootPayloadFieldTables,
  type RootVariantTable,
} from './common.js';
import {
  type RootPayloadEncoders,
  type RootPayloadReaders,
  payloadEncodersFromTables,
  payloadEnumReadersFromTables,
  payloadEnumEncodersFromTables,
  payloadReadersFromTables,
} from './payload.js';
import { SLICE_CODEC } from './nested.js';
import { SLICE_DEPTH_BUDGET } from '../primitives/reader.js';
import { WireStrictError } from '../primitives/errors.js';
import type { StrictReader } from '../primitives/reader.js';
import type { WireWriter } from '../primitives/writer.js';

// ---------------------------------------------------------------------------
// GetRecord (numeric round). The generated `DB_REQUEST_PAYLOAD_FIELDS
// ['get_record']` table predates the scope fence: the Rust variant
// (db_message.rs GetRecord) gained the mandatory member 4 `scopes`
// (`with = "scope_table_wire"`: an array of exact 2-tuples
// `[repo: str, incarnation: bin16]`), and member 3 `key` is the STRICT
// `record_id_wire` form — a msgpack bin-8 (0xc4) of exactly 16 bytes,
// never str/array. Because `ids/generated` is read-only, the variant is
// implemented locally here as a full payload reader/encoder override.
// ---------------------------------------------------------------------------

const GET_RECORD_STRINGS: readonly string[] = Object.freeze(['db', 'repo', 'table']);

function decodeFail(message: string): never {
  throw new WireStrictError('decode', message);
}

function shapeFail(message: string): never {
  throw new WireStrictError('invalid-shape', message);
}

/** Strict bin16 (`Incarnation` / `record_id_wire`): bin markers only, the
 * payload exactly 16 bytes; everything else is the `decode` class. */
function readBin16(reader: StrictReader, what: string): Uint8Array {
  const marker = reader.peekByte();
  if (marker !== 0xc4 && marker !== 0xc5 && marker !== 0xc6) {
    decodeFail(`${what} requires a msgpack bin, got marker ${marker === undefined ? 'end of input' : '0x' + marker.toString(16)}`);
  }
  const raw = reader.readBin();
  if (raw.length !== 16) decodeFail(`${what} must carry exactly 16 bytes, got ${raw.length}`);
  return raw;
}

interface ScopeTableValue {
  readonly repo: string;
  readonly incarnation: Uint8Array;
}

function readScopeTable(reader: StrictReader): ScopeTableValue {
  const count = reader.readArrayHeader();
  if (count !== 2) decodeFail(`scope entry must carry exactly 2 elements, got ${count}`);
  return { repo: reader.readStr(), incarnation: readBin16(reader, 'scope incarnation') };
}

function readGetRecord(reader: StrictReader): Record<string, unknown> {
  const count = reader.readStructHeader();
  const seen = new Set<number>();
  const members = new Map<number, unknown>();
  for (let i = 0; i < count; i += 1) {
    const key = reader.readIdentifier('get_record member key');
    const index = typeof key === 'bigint' ? Number(key) : key;
    if (typeof index !== 'number' || !Number.isInteger(index) || index < 0) {
      decodeFail('get_record member key must use an unsigned MessagePack integer');
    }
    if (seen.has(index)) decodeFail(`duplicate get_record member index ${index}`);
    seen.add(index);
    if (index <= 2) {
      members.set(index, reader.readStr());
    } else if (index === 3) {
      // `record_id_wire`: the preflight pins EXACTLY bin-8 (0xc4) with a
      // 16-byte payload; every other marker is the `decode` class.
      const marker = reader.peekByte();
      if (marker !== 0xc4) {
        decodeFail(`get_record key requires a msgpack bin-8, got marker ${marker === undefined ? 'end of input' : '0x' + marker.toString(16)}`);
      }
      const raw = reader.readBin();
      if (raw.length !== 16) decodeFail(`get_record key must carry exactly 16 bytes, got ${raw.length}`);
      members.set(3, raw);
    } else if (index === 4) {
      const length = reader.readArrayHeader();
      const scopes: ScopeTableValue[] = [];
      for (let s = 0; s < length; s += 1) scopes.push(readScopeTable(reader));
      members.set(4, scopes);
    } else {
      // serde's derived variant struct ignores an unknown member no field
      // owns (its value is still fully parsed).
      reader.skipValue(undefined, 'get_record member');
    }
  }
  const out: Record<string, unknown> = {};
  for (const [index, wire] of GET_RECORD_STRINGS.entries()) {
    const value = members.get(index);
    if (value === undefined) decodeFail(`missing get_record member "${wire}" at index ${index}`);
    out[wire] = value;
  }
  const key = members.get(3);
  if (key === undefined) decodeFail('missing get_record member "key" at index 3');
  out['key'] = key;
  const scopes = members.get(4);
  if (scopes === undefined) decodeFail('missing get_record member "scopes" at index 4');
  out['scopes'] = scopes;
  return out;
}

function writeGetRecord(writer: WireWriter, value: unknown): void {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) {
    throw new TypeError('get_record requires an object named-form value');
  }
  const record = value as Record<string, unknown>;
  for (const wire of Object.keys(record)) {
    if (wire !== 'db' && wire !== 'repo' && wire !== 'table' && wire !== 'key' && wire !== 'scopes') {
      shapeFail(`named-form value has undeclared struct field "${wire}"`);
    }
  }
  for (const wire of GET_RECORD_STRINGS) {
    if (typeof record[wire] !== 'string') {
      throw new TypeError(`get_record member "${wire}" requires a string`);
    }
  }
  const key = record['key'];
  if (!(key instanceof Uint8Array) || key.length !== 16) {
    throw new TypeError('get_record member "key" requires a 16-byte Uint8Array');
  }
  const scopes = record['scopes'];
  if (!Array.isArray(scopes)) {
    throw new TypeError('get_record member "scopes" requires an array of scope entries');
  }
  writer.writeMapHeader(5);
  for (const [index, wire] of GET_RECORD_STRINGS.entries()) {
    writer.writeUnsigned(index);
    writer.writeStr(record[wire] as string);
  }
  writer.writeUnsigned(3);
  writer.writeBin(key);
  writer.writeUnsigned(4);
  writer.writeArrayHeader(scopes.length);
  for (const scope of scopes) {
    if (typeof scope !== 'object' || scope === null || Array.isArray(scope)) {
      throw new TypeError('scope entry requires a { repo, incarnation } object');
    }
    const entry = scope as Record<string, unknown>;
    if (typeof entry['repo'] !== 'string') throw new TypeError('scope entry "repo" requires a string');
    const incarnation = entry['incarnation'];
    if (!(incarnation instanceof Uint8Array) || incarnation.length !== 16) {
      throw new TypeError('scope entry "incarnation" requires a 16-byte Uint8Array');
    }
    writer.writeArrayHeader(2);
    writer.writeStr(entry['repo'] as string);
    writer.writeBin(incarnation);
  }
}

const TABLE: RootVariantTable = DB_REQUEST_IDS as unknown as RootVariantTable;
const PAYLOAD_TABLES: RootPayloadFieldTables = DB_REQUEST_PAYLOAD_FIELDS as unknown as RootPayloadFieldTables;
// Round C4d: the seeded NEWTYPE-over-slice-enum payload variants (the
// payload IS the enum value; see `payloadEnumReadersFromTables`).
const PAYLOAD_ENUM_TABLES = DB_REQUEST_PAYLOAD_ENUMS as unknown as Readonly<Record<string, string>>;

const DEPTH_BUDGET = SLICE_DEPTH_BUDGET;
const PAYLOAD_READERS: RootPayloadReaders = {
  ...payloadReadersFromTables(PAYLOAD_TABLES, SLICE_CODEC, DEPTH_BUDGET),
  ...payloadEnumReadersFromTables(PAYLOAD_ENUM_TABLES, SLICE_CODEC, DEPTH_BUDGET),
  // Numeric round: `get_record` gains the mandatory scope fence (member 4).
  'get_record': (reader: StrictReader) => readGetRecord(reader),
};
const PAYLOAD_ENCODERS: RootPayloadEncoders = {
  ...payloadEncodersFromTables(PAYLOAD_TABLES, SLICE_CODEC, DEPTH_BUDGET),
  ...payloadEnumEncodersFromTables(PAYLOAD_ENUM_TABLES, SLICE_CODEC, DEPTH_BUDGET),
  'get_record': (writer: WireWriter, value: Record<string, unknown>) => writeGetRecord(writer, value),
};

export type DbRequestValue = { readonly op: string } & Readonly<Record<string, unknown>>;

export function encodeDbRequest(value: DbRequestValue): Uint8Array {
  return encodeRootValue('DbRequest', TABLE, PAYLOAD_ENCODERS, 'op', value);
}

export function decodeDbRequest(bytes: Uint8Array): DbRequestValue {
  return decodeRootValue('DbRequest', TABLE, PAYLOAD_READERS, 'op', bytes) as DbRequestValue;
}
