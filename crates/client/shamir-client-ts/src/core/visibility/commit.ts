import type { TransactionInfo } from '../types/write/batch.js';
import { CURRENT_QUERY_LANG_VERSION } from '../protocol/scram.js';
import { normalizeWait, validateTransactionVisibility } from './positions.js';
import type { VisibilityWait } from './types.js';
import { wireFaultLabel } from '../support/wire-dict/primitives/fault-codes.js';
import { fieldFaults } from '../support/errors.js';

/** A single attempt; transport uncertainty is not a committed/pending receipt. */
export async function commitTransaction(
  send: (request: object) => Promise<Record<string, unknown>>,
  db: string,
  txHandle: number | bigint,
  wait?: VisibilityWait,
): Promise<TransactionInfo> {
  const visibilityWait = wait === undefined ? undefined : normalizeWait(wait);
  let response: Record<string, unknown>;
  try {
    response = await send({
      op: 'tx_commit', query_version: CURRENT_QUERY_LANG_VERSION, db, tx_handle: txHandle,
      ...(visibilityWait === undefined ? {} : { visibility_wait: visibilityWait }),
    });
  } catch (error) {
    if (error instanceof Error && 'phase' in error && error.phase === 'request') {
      Object.assign(error, { retryable: false, acknowledgement: 'unknown' });
    }
    throw error;
  }
  if (response.kind !== 'tx_committed' || response.transaction === undefined) {
    throw new Error(`unexpected DbResponse kind for tx_commit: ${response.kind}`);
  }
  const transaction = response.transaction as TransactionInfo;
  // The wire `reason`/`error` members are numeric `WireFault` maps; fold to
  // the stable label the public TransactionInfo surface has always carried.
  const faults = fieldFaults(transaction.reason);
  if (faults.length > 0) transaction.faults = faults;
  const reasonLabel = wireFaultLabel(transaction.reason);
  if (reasonLabel !== undefined) transaction.reason = reasonLabel;
  const errorLabel = wireFaultLabel(transaction.error);
  if (errorLabel !== undefined) transaction.error = errorLabel;
  validateTransactionVisibility(transaction);
  return transaction;
}
