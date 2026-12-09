import { DB_RESPONSE_IDS, DB_RESPONSE_PAYLOAD_FIELDS } from '../ids/generated/ids.gen.js';
import {
  decodeRootValue,
  encodeRootValue,
  type RootPayloadFieldTables,
  type RootVariantTable,
} from './common.js';
import { payloadEncodersFromTables, payloadReadersFromTables } from './payload.js';
import { SLICE_CODEC } from './nested.js';
import { SLICE_DEPTH_BUDGET } from '../primitives/reader.js';

const TABLE: RootVariantTable = DB_RESPONSE_IDS as unknown as RootVariantTable;
const PAYLOAD_TABLES: RootPayloadFieldTables = DB_RESPONSE_PAYLOAD_FIELDS as unknown as RootPayloadFieldTables;

const DEPTH_BUDGET = SLICE_DEPTH_BUDGET;
const PAYLOAD_READERS = payloadReadersFromTables(PAYLOAD_TABLES, SLICE_CODEC, DEPTH_BUDGET);
const PAYLOAD_ENCODERS = payloadEncodersFromTables(PAYLOAD_TABLES, SLICE_CODEC, DEPTH_BUDGET);

export type DbResponseValue = { readonly kind: string } & Readonly<Record<string, unknown>>;

export function encodeDbResponse(value: DbResponseValue): Uint8Array {
  return encodeRootValue('DbResponse', TABLE, PAYLOAD_ENCODERS, 'kind', value);
}

export function decodeDbResponse(bytes: Uint8Array): DbResponseValue {
  return decodeRootValue('DbResponse', TABLE, PAYLOAD_READERS, 'kind', bytes) as DbResponseValue;
}
