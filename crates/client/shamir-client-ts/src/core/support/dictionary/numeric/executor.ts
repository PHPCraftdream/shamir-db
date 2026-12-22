/**
 * The numeric `execute` without a session: lower by the cached dictionaries,
 * encode, decode, name the reply. `ShamirClient` uses the same lowering,
 * decoding and `NumericSession` over its own envelope; the Node package
 * calls `createNumericExecutor` over its transport.
 *
 * PLATFORM-AGNOSTIC.
 */

import { CURRENT_QUERY_LANG_VERSION } from '../../../protocol/scram.js';
import { validateTransactionVisibility } from '../../../visibility/positions.js';
import { responseError } from '../../../visibility/errors.js';
import { ShamirDbError } from '../../errors.js';
import {
  BridgeUnsupportedError,
  decodeDbReply,
  deriveGrantExpectations,
  lowerDbRequest,
} from '../../wire-dict/adapters/impl/c4d/bridge/db-bridge.js';
import { sliceCodec } from '../../wire-dict/adapters/slice-codec.js';
import { WireStrictError } from '../../wire-dict/primitives/errors.js';
import { REQUEST_DEPTH_BUDGET } from '../../wire-dict/primitives/slice-depth.js';
import { WireWriter } from '../../wire-dict/primitives/writer.js';
import '../../wire-dict/root/request.js';
import { DictionaryCache } from '../dictionary-cache.js';
import { prepareDictionaryRequest, wireDictionaryTransport } from '../dictionary-execute.js';
import type { BatchResponse } from '../../../types/write/batch.js';
import { NumericSession, type AbsentNames } from './session.js';

/** The one call the executor needs from its host. */
export interface NumericTransport {
  /** `batchBytes` is a numeric `BatchRequest`; resolves a numeric `DbResponse`. */
  execute(db: string, batchBytes: Uint8Array): Promise<Uint8Array>;
}

export interface NumericExecutor {
  /** A public (named) batch in, a public batch response out. */
  execute(db: string, batch: object): Promise<BatchResponse>;
}

/** Lower one public `DbRequest` into the form the numeric codecs write. */
export function lowerForWire(cache: DictionaryCache, req: object, absent?: AbsentNames): { op: string } {
  const prepared = prepareDictionaryRequest(req, cache, (r) => {
    const db = (r as Record<string, unknown>)['db'];
    return typeof db === 'string' ? db : undefined;
  }, absent);
  return lowerDbRequest(prepared.request as { op: string }, prepared.ctx);
}

/** The bytes of one batch; a batch that cannot be written is refused before anything is sent. */
function batchBytes(cache: DictionaryCache, req: object, absent: AbsentNames): Uint8Array {
  try {
    const lowered = lowerForWire(cache, req, absent) as { op: string; batch?: unknown };
    const writer = new WireWriter();
    sliceCodec().write(writer, 'BatchRequest', lowered.batch, REQUEST_DEPTH_BUDGET);
    return writer.finish();
  } catch (error) {
    if (error instanceof WireStrictError || error instanceof BridgeUnsupportedError) {
      throw new ShamirDbError('validation', error.message);
    }
    throw error;
  }
}

/**
 * Dictionaries are learned on demand through `transport`; pass `dictionaries`
 * to seed them with what the authorization delivered.
 */
export function createNumericExecutor(
  transport: NumericTransport,
  dictionaries: DictionaryCache = new DictionaryCache(),
): NumericExecutor {
  const roundtrip = async (req: object, absent: AbsentNames): Promise<Record<string, unknown>> => {
    const { db, batch } = req as { db: string; batch: object };
    const bytes = batchBytes(dictionaries, req, absent);
    const reply = decodeDbReply(await transport.execute(db, bytes), deriveGrantExpectations(batch));
    if (reply['kind'] !== 'batch') throw responseError(reply);
    return reply;
  };
  const execute = async (db: string, batch: object): Promise<BatchResponse> => {
    const req = { op: 'execute', query_version: CURRENT_QUERY_LANG_VERSION, db, batch };
    const response = (await session.send(req, roundtrip))['response'] as BatchResponse;
    if (response.transaction != null) validateTransactionVisibility(response.transaction);
    return response;
  };
  const session: NumericSession = new NumericSession(dictionaries, wireDictionaryTransport(execute));
  return { execute };
}
