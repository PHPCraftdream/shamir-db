import { DB_RESPONSE_IDS } from '../ids/ids.gen.js';
import {
  decodeRootValue,
  encodeRootValue,
  readStructPayload,
  writeStructPayload,
  type RootPayloadEncoders,
  type RootPayloadReaders,
  type RootStructField,
  type RootVariantTable,
} from './common.js';
import { WireWriter } from '../writer.js';
import { StrictReader } from '../reader.js';

const TABLE: RootVariantTable = DB_RESPONSE_IDS as unknown as RootVariantTable;

const TX_ROLLED_BACK_FIELDS: readonly RootStructField[] = [{ index: 0, wire: 'tx_handle', type: 'u64' }];

const PAYLOAD_READERS: RootPayloadReaders = {
  tx_rolled_back: (reader: StrictReader) => readStructPayload(reader, TX_ROLLED_BACK_FIELDS),
};

const PAYLOAD_ENCODERS: RootPayloadEncoders = {
  tx_rolled_back: (writer: WireWriter, value: Record<string, unknown>) =>
    writeStructPayload(writer, TX_ROLLED_BACK_FIELDS, value),
};

export type DbResponseValue = { readonly kind: string } & Readonly<Record<string, unknown>>;

export function encodeDbResponse(value: DbResponseValue): Uint8Array {
  return encodeRootValue('DbResponse', TABLE, PAYLOAD_ENCODERS, 'kind', value);
}

export function decodeDbResponse(bytes: Uint8Array): DbResponseValue {
  return decodeRootValue('DbResponse', TABLE, PAYLOAD_READERS, 'kind', bytes) as DbResponseValue;
}
