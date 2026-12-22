import { ShamirClient } from './core/client/client.js';

import { NodePlatform } from './platform/node.js';
import { NodeSessionPlatform } from './platform/session/native-platform.js';
import type { ConnectOptions, ConnectLocalOptions, ResumeOptions, ResumeLocalOptions } from './core/types/connection.js';
import { ShamirDbError } from './core/support/errors.js';

/**
 * Open an authenticated ShamirDB connection from Node.js.
 * Uses `ws` for the socket and `node:crypto` for HMAC/SHA256.
 */
export async function connect(opts: ConnectOptions): Promise<ShamirClient> {
  if (!opts || typeof opts !== 'object') throw new ShamirDbError('invalid_request', 'Invalid connection options');
  return ShamirClient.connect(NodeSessionPlatform, opts);
}

/**
 * Open an authenticated ShamirDB connection over local IPC (Unix domain
 * socket / Windows Named Pipe, spec TRANSPORT_UNIX.md) from Node.js. No
 * TLS — the OS-level access boundary (file permissions / DACL, enforced
 * server-side) stands in for transport encryption. Node-only: NOT exported
 * from `browser.ts` — a browser sandbox has no filesystem/pipe access.
 */
export async function connectLocal(opts: ConnectLocalOptions): Promise<ShamirClient> {
  return ShamirClient.connectLocal(NodePlatform, opts);
}

/**
 * Fast reconnection from Node.js using a resumption ticket from a previous
 * session. Skips the full SCRAM handshake.
 */
export async function resume(opts: ResumeOptions): Promise<ShamirClient> {
  return ShamirClient.resume(NodeSessionPlatform, opts);
}

/**
 * Fast reconnection over local IPC (Unix domain socket / Windows Named Pipe)
 * from Node.js using a resumption ticket from a previous session. Skips the
 * full SCRAM handshake; no server identity proof is exchanged (binding 0x00).
 * Node-only: NOT exported from `browser.ts`.
 */
export async function resumeLocal(opts: ResumeLocalOptions): Promise<ShamirClient> {
  return ShamirClient.resumeLocal(NodePlatform, opts);
}

export { VisibilityError } from './core/visibility/errors.js';
export type { TransactionResult, TransactionOptions } from './core/visibility/types.js';
export {
  extractReceipts,
  reconcileReceipts,
  executeWithReceipts,
  decodeChangesSince,
} from './core/receipts/index.js';
export type {
  AliasReceipt,
  ChangesSinceEvent,
  ChangesSinceRecordChange,
  ChangesSinceResult,
  RepoObservation,
} from './core/receipts/index.js';
export { ShamirClient };
export {
  ShamirDbError,
  ShamirTimeoutError,
  ServerIdentityChangedError,
  ChallengeLayoutError,
  HandshakeVersionMismatchError,
  isRetryableCode,
  isVersionConflict,
  faultCodeClientAction,
  isCursorHandleLost,
  RETRYABLE_ERROR_CODES,
} from './core/support/errors.js';
export type { FaultClientAction } from './core/support/errors.js';
export type {
  TxOpened,
  ScramUserCreated,
  SuperuserSet,
  ReplicatorSet,
} from './core/client/client.js';
export { SubscriptionRouter } from './core/client/subscription-router.js';
export type { SubscriptionEvent } from './core/client/subscription-router.js';
export { SubscriptionHandle } from './core/client/subscription-handle.js';
export { CursorIterator } from './core/client/cursor-iterator.js';
export type { ResumeOptions, ResumeLocalOptions, ConnectLocalOptions };
export type { Db, Tx } from './core/client/db.js';
export * from './core/builders/index.js';
export * from './core/builders/admin/schema-migration/index.js';
export * from './core/builders/admin/activity/index.js';
export * from './core/builders/admin/auth-key/index.js';
export type * from './core/types/index.js';
