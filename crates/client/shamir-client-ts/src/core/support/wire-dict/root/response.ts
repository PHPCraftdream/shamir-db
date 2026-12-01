import { DB_RESPONSE_IDS, DB_RESPONSE_PAYLOAD_FIELDS } from '../ids/ids.gen.js';
import {
  decodeRootValue,
  encodeRootValue,
  payloadEncodersFromTables,
  payloadReadersFromTables,
  type RootPayloadFieldTables,
  type RootVariantTable,
} from './common.js';

const TABLE: RootVariantTable = DB_RESPONSE_IDS as unknown as RootVariantTable;
const PAYLOAD_TABLES: RootPayloadFieldTables = DB_RESPONSE_PAYLOAD_FIELDS as unknown as RootPayloadFieldTables;

const PAYLOAD_READERS = payloadReadersFromTables(PAYLOAD_TABLES);
const PAYLOAD_ENCODERS = payloadEncodersFromTables(PAYLOAD_TABLES);

export type DbResponseValue = { readonly kind: string } & Readonly<Record<string, unknown>>;

export function encodeDbResponse(value: DbResponseValue): Uint8Array {
  return encodeRootValue('DbResponse', TABLE, PAYLOAD_ENCODERS, 'kind', value);
}

export function decodeDbResponse(bytes: Uint8Array): DbResponseValue {
  return decodeRootValue('DbResponse', TABLE, PAYLOAD_READERS, 'kind', bytes) as DbResponseValue;
}
