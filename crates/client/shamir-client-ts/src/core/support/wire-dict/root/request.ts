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

const TABLE: RootVariantTable = DB_REQUEST_IDS as unknown as RootVariantTable;
const PAYLOAD_TABLES: RootPayloadFieldTables = DB_REQUEST_PAYLOAD_FIELDS as unknown as RootPayloadFieldTables;
// Round C4d: the seeded NEWTYPE-over-slice-enum payload variants (the
// payload IS the enum value; see `payloadEnumReadersFromTables`).
const PAYLOAD_ENUM_TABLES = DB_REQUEST_PAYLOAD_ENUMS as unknown as Readonly<Record<string, string>>;

const DEPTH_BUDGET = SLICE_DEPTH_BUDGET;
const PAYLOAD_READERS: RootPayloadReaders = {
  ...payloadReadersFromTables(PAYLOAD_TABLES, SLICE_CODEC, DEPTH_BUDGET),
  ...payloadEnumReadersFromTables(PAYLOAD_ENUM_TABLES, SLICE_CODEC, DEPTH_BUDGET),
};
const PAYLOAD_ENCODERS: RootPayloadEncoders = {
  ...payloadEncodersFromTables(PAYLOAD_TABLES, SLICE_CODEC, DEPTH_BUDGET),
  ...payloadEnumEncodersFromTables(PAYLOAD_ENUM_TABLES, SLICE_CODEC, DEPTH_BUDGET),
};

export type DbRequestValue = { readonly op: string } & Readonly<Record<string, unknown>>;

export function encodeDbRequest(value: DbRequestValue): Uint8Array {
  return encodeRootValue('DbRequest', TABLE, PAYLOAD_ENCODERS, 'op', value);
}

export function decodeDbRequest(bytes: Uint8Array): DbRequestValue {
  return decodeRootValue('DbRequest', TABLE, PAYLOAD_READERS, 'op', bytes) as DbRequestValue;
}
