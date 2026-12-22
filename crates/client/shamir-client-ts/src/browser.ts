import { ShamirClient } from './core/client/client.js';
import { BrowserPlatform } from './platform/browser.js';
import type { ConnectOptions, ResumeOptions } from './core/types/connection.js';
import { ShamirDbError } from './core/support/errors.js';

/**
 * Open an authenticated ShamirDB connection from a browser.
 * Uses native WebSocket and WebCrypto / argon2-browser.
 */
export async function connect(opts: ConnectOptions): Promise<ShamirClient> {
  if (!opts || typeof opts !== 'object') throw new ShamirDbError('invalid_request', 'Invalid connection options');
  return ShamirClient.connect(BrowserPlatform, opts);
}

/**
 * Fast reconnection from the browser using a resumption ticket from a
 * previous browser-profile session (binding mode 0x02: no `resume_proof`
 * exchange — the ticket is sent right after the WSS link is up, exactly as
 * the Node `resume` does for this profile). Transports 'tcp' and 'ws-native'
 * are Node only and throw here (no `openNativeLink` on the browser platform).
 */
export async function resume(opts: ResumeOptions): Promise<ShamirClient> {
  return ShamirClient.resume(BrowserPlatform, opts);
}

export type { SubscriptionEvent } from './core/client/subscription-router.js';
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
export type { TxOpened, ScramUserCreated } from './core/client/client.js';
export type { Db, Tx } from './core/client/db.js';
export * from './core/builders/index.js';
export * from './core/builders/admin/schema-migration/index.js';
export * from './core/builders/admin/activity/index.js';
export * from './core/builders/admin/auth-key/index.js';
export type * from './core/types/index.js';
