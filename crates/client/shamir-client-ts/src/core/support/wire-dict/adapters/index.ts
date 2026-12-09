/**
 * Public surface of the wire-dict adapters (re-exports only; see
 * `adapter.ts` for the closed interface and `registry.ts` for the closed
 * registry).
 */

export type { WireDictAdapter } from './adapter.js';
export { ADAPTERS, getAdapter } from './registry.js';
export { TABLE_REF_ADAPTER } from './impl/c4c2/table-ref.js';
export { RECORD_ID_ADAPTER } from './impl/c4c2/record-id.js';
export { DURABILITY_OVERRIDE_ADAPTER } from './impl/c4c2/durability-override.js';
export { TRANSACTION_INFO_ADAPTER } from './impl/c4c2/transaction-info.js';
export { FILTER_ADAPTER } from './impl/c4e/filter.js';
export { FILTER_VALUE_ADAPTER } from './impl/c4e/filter-value.js';
// Round C4d: the three hand-written admin request adapters.
export {
  LIST_ACTIVITY_REQ_ADAPTER,
  LIST_SHAPE_STATS_REQ_ADAPTER,
  RESET_SHAPE_STATS_REQ_ADAPTER,
} from './impl/c4d/requests.js';
// Round C4hi: the raw-bin serde_bytes `ByteBuf` adapter.
export { BYTE_BUF_ADAPTER } from './impl/c4hi/byte-buf.js';
// Round C4j: the two data-terminal adapters.
export { INSERTED_RECORD_ADAPTER } from './impl/c4j/inserted-record.js';
export { QUERY_VALUE_ADAPTER } from './impl/c4j/query-value.js';
// Round C4k: the flat-21-field FieldRuleDto adapter and the QueryRecord
// passthrough record terminal (exact literals: query_record_tests.rs).
export { FIELD_RULE_DTO_ADAPTER } from './impl/c4k/field-rule-dto.js';
export { QUERY_RECORD_ADAPTER } from './impl/c4k/query-record.js';
