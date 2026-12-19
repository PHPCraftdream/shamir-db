import { ShamirDbError, dbFaultDetail } from '../support/errors.js';
import { position } from './positions.js';

const codes = new Set(['as_of_visibility_timeout', 'as_of_future_version',
  'as_of_reopen_required', 'resync_required', 'visibility_future_version', 'visibility_wait_invalid',
  'write_committed_visibility_pending']);

/** Only AsOf timeout currently has structured positions on the wire. */
export class VisibilityError extends ShamirDbError {
  readonly requested?: bigint;
  readonly visible_through?: bigint;
  readonly blocking_version?: bigint;

  constructor(response: Record<string, unknown>) {
    // The numeric WireFault carries NO server text (FK1 §15): render the
    // prose locally from the code; a structured visibility timeout reply
    // may still carry its own local message member.
    super(String(response.code), typeof response.message === 'string'
      ? response.message
      : dbFaultDetail(String(response.code)));
    this.name = 'VisibilityError';
    Object.setPrototypeOf(this, VisibilityError.prototype);
    if (response.kind === 'as_of_visibility_timeout') {
      this.requested = position(response.requested);
      this.visible_through = position(response.visible_through);
      this.blocking_version = position(response.blocking_version);
    }
  }
}

export function responseError(response: Record<string, unknown>): Error {
  try {
    const code = String(response.code ?? 'unknown');
    return codes.has(code) ? new VisibilityError(response)
      : new ShamirDbError(code, dbFaultDetail(code));
  } catch (error) {
    return error instanceof Error ? error : new Error(String(error));
  }
}
