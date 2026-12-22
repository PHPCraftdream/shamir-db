/** `createNumericExecutor` over a transport that speaks only numeric bytes. */

import { describe, expect, it } from 'vitest';
import { createNumericExecutor, decodeReplResponse, encodeReplRequest } from '../../../../../numeric.js';
import { sliceCodec } from '../../../wire-dict/adapters/slice-codec.js';
import { StrictReader } from '../../../wire-dict/primitives/reader.js';
import { WireWriter } from '../../../wire-dict/primitives/writer.js';
import { REQUEST_DEPTH_BUDGET } from '../../../wire-dict/primitives/slice-depth.js';
import { encodeDbResponse } from '../../../wire-dict/root/response.js';
import { INC } from './fixtures.js';

const response = (records: unknown[]) => encodeDbResponse({
  kind: 'batch',
  response: { id: 0, results: { 0: { records } }, execution_plan: [], execution_time_us: 0 },
} as never);

describe('createNumericExecutor', () => {
  it('learns the dictionary, sends a BatchRequest and names the rows', async () => {
    const seen: string[] = [];
    const executor = createNumericExecutor({
      async execute(_db, bytes) {
        const batch = sliceCodec().read(new StrictReader(bytes), 'BatchRequest', REQUEST_DEPTH_BUDGET) as any;
        const op = batch.queries['0'].op;
        seen.push(op.variant);
        if (op.variant === 'interner_dump') {
          return response([{ typedReply: 21, '0': 60, '1': INC, '2': 1n, '3': [[1n, 'age']] }]);
        }
        return response([{ rowKind: 'full', value: { entries: [{ key: 1n, value: 30 }] } }]);
      },
    });
    const reply = await executor.execute('app', {
      id: 'mine',
      queries: { r: { from: 'users', where: { op: 'eq', field: ['age'], value: 30 } } },
    });
    expect(seen).toEqual(['interner_dump', 'from']);
    expect(reply.id).toBe('mine');
    expect(reply.results['r']?.records).toEqual([{ age: 30 }]);
  });

  it('an error reply is thrown with its code', async () => {
    const executor = createNumericExecutor({
      execute: async () => encodeDbResponse({ kind: 'error', code: 'access_denied' } as never),
    });
    await expect(executor.execute('app', { id: 1, queries: {} })).rejects.toThrow('access_denied');
  });
});

describe('replication codecs', () => {
  it('encodes a bare ReplRequest and decodes a bare ReplResponse', () => {
    const request = { variant: 'hello', proto_ver: 2, node_id: 'f1' };
    const reader = new StrictReader(encodeReplRequest(request));
    expect(sliceCodec().read(reader, 'ReplRequest', REQUEST_DEPTH_BUDGET)).toMatchObject(request);
    const writer = new WireWriter();
    sliceCodec().write(writer, 'ReplResponse', { variant: 'error', leader_epoch: 1, fault_code: 3 }, 8);
    expect(decodeReplResponse(writer.finish())).toMatchObject({ variant: 'error' });
  });
});
