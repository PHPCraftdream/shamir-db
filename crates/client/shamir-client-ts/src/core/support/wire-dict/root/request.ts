import { DB_REQUEST_IDS, DB_REQUEST_PAYLOAD_FIELDS } from '../ids/generated/ids.gen.js';
import {
  decodeRootValue,
  encodeRootValue,
  type RootPayloadFieldTables,
  type RootVariantTable,
} from './common.js';
import { payloadEncodersFromTables, payloadReadersFromTables } from './payload.js';
import { SLICE_CODEC } from './nested.js';
import { SLICE_DEPTH_BUDGET } from '../primitives/reader.js';

const TABLE: RootVariantTable = DB_REQUEST_IDS as unknown as RootVariantTable;
const PAYLOAD_TABLES: RootPayloadFieldTables = DB_REQUEST_PAYLOAD_FIELDS as unknown as RootPayloadFieldTables;

const DEPTH_BUDGET = SLICE_DEPTH_BUDGET;
const PAYLOAD_READERS = payloadReadersFromTables(PAYLOAD_TABLES, SLICE_CODEC, DEPTH_BUDGET);
const PAYLOAD_ENCODERS = payloadEncodersFromTables(PAYLOAD_TABLES, SLICE_CODEC, DEPTH_BUDGET);

export type DbRequestValue = { readonly op: string } & Readonly<Record<string, unknown>>;

export function encodeDbRequest(value: DbRequestValue): Uint8Array {
  return encodeRootValue('DbRequest', TABLE, PAYLOAD_ENCODERS, 'op', value);
}

export function decodeDbRequest(bytes: Uint8Array): DbRequestValue {
  return decodeRootValue('DbRequest', TABLE, PAYLOAD_READERS, 'op', bytes) as DbRequestValue;
}
