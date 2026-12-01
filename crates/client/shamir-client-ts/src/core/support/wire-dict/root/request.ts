import { DB_REQUEST_IDS } from '../ids/ids.gen.js';
import { decodeRootValue, encodeRootValue, type RootVariantTable } from './common.js';

const TABLE: RootVariantTable = DB_REQUEST_IDS as unknown as RootVariantTable;

export type DbRequestValue = { readonly op: string } & Readonly<Record<string, unknown>>;

export function encodeDbRequest(value: DbRequestValue): Uint8Array {
  return encodeRootValue('DbRequest', TABLE, {}, 'op', value);
}

export function decodeDbRequest(bytes: Uint8Array): DbRequestValue {
  return decodeRootValue('DbRequest', TABLE, {}, 'op', bytes) as DbRequestValue;
}
