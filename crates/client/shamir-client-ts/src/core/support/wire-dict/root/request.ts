import { DB_REQUEST_IDS, DB_REQUEST_PAYLOAD_FIELDS } from '../ids/ids.gen.js';
import {
  decodeRootValue,
  encodeRootValue,
  payloadEncodersFromTables,
  payloadReadersFromTables,
  type RootPayloadFieldTables,
  type RootVariantTable,
} from './common.js';

const TABLE: RootVariantTable = DB_REQUEST_IDS as unknown as RootVariantTable;
const PAYLOAD_TABLES: RootPayloadFieldTables = DB_REQUEST_PAYLOAD_FIELDS as unknown as RootPayloadFieldTables;

const PAYLOAD_READERS = payloadReadersFromTables(PAYLOAD_TABLES);
const PAYLOAD_ENCODERS = payloadEncodersFromTables(PAYLOAD_TABLES);

export type DbRequestValue = { readonly op: string } & Readonly<Record<string, unknown>>;

export function encodeDbRequest(value: DbRequestValue): Uint8Array {
  return encodeRootValue('DbRequest', TABLE, PAYLOAD_ENCODERS, 'op', value);
}

export function decodeDbRequest(bytes: Uint8Array): DbRequestValue {
  return decodeRootValue('DbRequest', TABLE, PAYLOAD_READERS, 'op', bytes) as DbRequestValue;
}
