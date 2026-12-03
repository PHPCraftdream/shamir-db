/**
 * Public surface of the wire-dict adapters (re-exports only; see
 * `adapter.ts` for the closed interface and `registry.ts` for the closed
 * registry).
 */

export type { WireDictAdapter } from './adapter.js';
export { ADAPTERS, getAdapter } from './registry.js';
export { TABLE_REF_ADAPTER } from './impl/table-ref.js';
export { RECORD_ID_ADAPTER } from './impl/record-id.js';
export { DURABILITY_OVERRIDE_ADAPTER } from './impl/durability-override.js';
export { TRANSACTION_INFO_ADAPTER } from './impl/transaction-info.js';
export { FILTER_ADAPTER } from './impl/c4e/filter.js';
export { FILTER_VALUE_ADAPTER } from './impl/c4e/filter-value.js';
// Round C4d: the three hand-written admin request adapters.
export {
  LIST_ACTIVITY_REQ_ADAPTER,
  LIST_SHAPE_STATS_REQ_ADAPTER,
  RESET_SHAPE_STATS_REQ_ADAPTER,
} from './impl/c4d/requests.js';
