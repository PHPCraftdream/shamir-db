/**
 * `@shamir/client/numeric` — the numeric wire without the TypeScript session,
 * for a host with its own transport (the Node package).
 *
 * - `createNumericExecutor(transport)` — `execute(db, batch)` with public
 *   names on both sides.
 * - `encodeReplRequest` / `decodeReplResponse` — the replication pull frames,
 *   which carry no names to resolve.
 */

export {
  createNumericExecutor,
  type NumericExecutor,
  type NumericTransport,
} from './core/support/dictionary/numeric/executor.js';
export {
  decodeReplResponse,
  encodeReplRequest,
} from './core/support/wire-dict/adapters/impl/c4l/repl-roots.js';
