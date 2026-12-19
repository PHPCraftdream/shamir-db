import { describe, expect, it, vi } from 'vitest';
import { ApiToken } from '../../api-token.js';
import { subscribe } from '../../../core/builders/stream/subscribe.js';
import { Batch } from '../../../core/builders/write/batch.js';
import { Query } from '../../../core/builders/read/query.js';
import { createTokenWsClient } from '../token-ws-client.js';
import { createTokenOperations } from '../../token-client.js';
import { TokenTransportError } from '../../../core/protocol/token/errors.js';
import { WireWriter } from '../../../core/support/wire-dict/primitives/writer.js';
import type { WireValue } from '../../../core/support/wire-dict/primitives/reader.js';
import { decodeDbRequest } from '../../../core/support/wire-dict/root/request.js';
import { decodeRequestEnvelope } from '../../../core/support/wire-dict/adapters/impl/c4d/session-envelope.js';
import {
  mockSessionEnvelope,
  numericPushEnvelope,
} from '../../../core/support/wire-dict/__tests__/numeric-envelope.js';
import type { TokenSocket, TokenSocketCloseEvent, TokenPlatform } from '../../../platform/token/types.js';

class TestSocket implements TokenSocket {
  frames: Uint8Array[] = [];
  private message: ((data: Uint8Array) => void) | undefined;
  private early: Uint8Array[] = [];
  private closes: Array<(event: TokenSocketCloseEvent) => void> = [];
  onSend: ((data: Uint8Array) => void) | undefined;
  async close(code = 1000): Promise<void> { for (const handler of this.closes) handler({ code, reason: 'peer detail', wasClean: true }); }
  send(data: Uint8Array): void { this.frames.push(data); this.onSend?.(data); }
  onMessage(handler: (data: Uint8Array) => void): void { this.message = handler; for (const frame of this.early.splice(0)) handler(frame); }
  onClose(handler: (event: TokenSocketCloseEvent) => void): void { this.closes.push(handler); }
  receive(value: unknown): void {
    const data = mockSessionEnvelope(value) ?? numericBinding();
    if (this.message) this.message(data);
    else this.early.push(data);
  }
  receiveRaw(data: Uint8Array): void { if (this.message) this.message(data); else this.early.push(data); }
}

const token = ApiToken.from(`shk1.${'A'.repeat(21)}A.${'A'.repeat(42)}A`);
function numericBytes(value: WireValue): Uint8Array {
  const writer = new WireWriter();
  writer.writeValue(value);
  return writer.finish();
}
function numericBinding(): Uint8Array {
  return numericBytes({ entries: [{ key: 'ok', value: true }, { key: 'sid', value: new Uint8Array(32).fill(1) }, { key: 'expires_at_ns', value: 1n }] });
}
function numericReply(kind: number, fields: Array<{ key: number; value: WireValue }> = []): Uint8Array {
  return numericBytes(fields.length === 0 ? kind : { entries: [{ key: kind, value: { entries: fields } }] });
}
function numericBatchReply(results: Record<string, WireValue> = {}): Uint8Array {
  // Results keys are NUMERIC OpSlot u64s on the wire (BatchResponse.results),
  // so decimal fixture keys are written as unsigned integers, not strings.
  const slotKey = (key: string): number | string => (/^\d+$/.test(key) ? Number(key) : key);
  return numericBytes({ entries: [{ key: 3, value: { entries: [{ key: 0, value: { entries: [{ key: 0, value: 1 }, { key: 1, value: { entries: Object.entries(results).map(([key, value]) => ({ key: slotKey(key), value })) } }, { key: 2, value: [] }, { key: 4, value: 1 }] } }] } }] });
}
function grantedResult(sub: number): WireValue {
  return { entries: [{ key: 1, value: [] }, { key: 4, value: { entries: [{ key: 9, value: { entries: [{ key: 0, value: true }, { key: 1, value: 1 }, { key: 2, value: sub }] } }] } }] };
}
function unsubscribedResult(sub: number): WireValue {
  return { entries: [{ key: 1, value: [] }, { key: 4, value: { entries: [{ key: 10, value: { entries: [{ key: 0, value: true }, { key: 1, value: sub }] } }] } }] };
}

describe('token websocket client regressions', () => {
  it('rejects pessimistic transactions before invoking the callback or sending', async () => {
    const socket = new TestSocket();
    const platform: TokenPlatform = { runtime: 'node', async requestHttp() { throw new Error('unexpected HTTP request'); }, async openTokenSocket() { return socket; }, async close() {} };
    const client = await createTokenWsClient({ auth: 'token', channel: 'ws', token, url: 'wss://example.test' } as never, () => platform, async () => { socket.receive({ ok: true, sid: new Uint8Array(32).fill(1), expires_at_ns: 1n }); return socket; });
    const callback = vi.fn();
    await expect(client.db('db').tx(callback, { isolation: 'pessimistic' as never })).rejects.toMatchObject({ code: 'invalid_request' });
    expect(callback).not.toHaveBeenCalled(); expect(socket.frames).toHaveLength(0); await client.close();
  });

  it('unsubscribes every server grant when the local subscription cap is exceeded', async () => {
    const socket = new TestSocket();
    const platform: TokenPlatform = { runtime: 'node', async requestHttp() { throw new Error('unexpected HTTP request'); }, async openTokenSocket() { return socket; }, async close() {} };
    const client = await createTokenWsClient({ auth: 'token', channel: 'ws', token, url: 'wss://example.test' } as never, () => platform, async () => { socket.receive({ ok: true, sid: new Uint8Array(32).fill(1), expires_at_ns: 1n }); return socket; });
    const batch = Batch.create(); const names: string[] = [];
    for (let index = 0; index < 129; index++) { const alias = `live${index}`; names.push(alias); batch.add(alias, subscribe({ store: 'main', table: 'items' })); }
    const live = client.db('db').runLive(batch);
    socket.onSend = (frame) => {
      if (socket.frames.length === 1) return;
      const outer = decodeRequestEnvelope(frame);
      const request = decodeDbRequest(outer.req) as { batch?: { queries?: { '0'?: { op?: { unsubscribe?: number } } } } };
      const unsub = request.batch?.queries?.['0']?.op?.unsubscribe;
      if (unsub !== undefined) socket.receive({ rid: outer.requestId, res: numericBatchReply({ '0': unsubscribedResult(unsub) }) });
    };
    const results: Record<string, WireValue> = {};
    for (const [, sub] of names.map((name, id) => [name, id] as const)) results[String(sub)] = grantedResult(sub);
    socket.receive({ rid: 1, res: numericBatchReply(results) });
    const rejection = expect(live).rejects.toMatchObject({ code: 'token_limit_reached' }); await rejection;
    expect(socket.frames).toHaveLength(130);
    const unsubscriptions = socket.frames.slice(1).map((frame) => decodeDbRequest(decodeRequestEnvelope(frame).req) as unknown as { batch: { queries: { '0': { op: { unsubscribe: number } } } } });
    const unsubscribedIds = unsubscriptions.map((request) => request.batch.queries['0'].op.unsubscribe);
    expect(unsubscribedIds).toHaveLength(129); expect(unsubscribedIds).toEqual(expect.arrayContaining(Array.from({ length: 129 }, (_, id) => id)));
    socket.onSend = undefined; const usable = client.ping(); socket.receive({ rid: 131, res: numericReply(0) });
    await expect(usable).resolves.toMatchObject({ kind: 'pong' }); await client.close();
  });

  it('closes platform on rejected socket connection and preserves original failure', async () => {
    const socket = new TestSocket(); const closedPlatform = vi.fn(async () => { throw new Error('cleanup failure'); });
    const original = new TokenTransportError('network_error', 'sanitized connect failure');
    const client = createTokenWsClient({ auth: 'token', channel: 'ws', token, url: 'wss://example.test' } as never, () => ({ runtime: 'node', requestHttp: async () => { throw new Error('unexpected HTTP request'); }, openTokenSocket: async () => socket, close: closedPlatform }), async () => { throw original; });
    await expect(client).rejects.toBe(original); expect(closedPlatform).toHaveBeenCalledTimes(1);
  });

  it('closes platform when browser rejects remote ws plaintext', async () => {
    const closedPlatform = vi.fn(async () => {}); const openSocket = vi.fn(async () => new TestSocket());
    const client = createTokenWsClient({ auth: 'token', channel: 'ws', token, url: 'ws://remote.example' } as never, () => ({ runtime: 'browser', requestHttp: async () => { throw new Error('unexpected HTTP request'); }, openTokenSocket: openSocket, close: closedPlatform }));
    await expect(client).rejects.toMatchObject({ code: 'invalid_request' }); expect(openSocket).not.toHaveBeenCalled(); expect(closedPlatform).toHaveBeenCalledTimes(1);
  });

  it('reuses nested batch builders and rejects cyclic wire input', async () => {
    const sent: unknown[] = [];
    const operations = createTokenOperations({ auth: 'token', channel: 'http', token, url: 'https://example.test' }, { async request(request) { sent.push(request); return { kind: 'batch', response: { id: 1, results: {}, execution_plan: [], execution_time_us: 1 } }; }, async close() {} });
    const shared = Batch.create().add('read', Query.from('items')).build();
    const nested = Batch.create().subBatch('first', shared).subBatch('second', shared).build();
    await expect(operations.execute('db', nested)).resolves.toBeDefined();
    // Direct wire assembly keeps the cycle itself intact for validator coverage.
    const cyclic: { id: number; queries: Record<string, unknown> } = { id: 4, queries: {} }; cyclic.queries.loop = { batch: cyclic };
    await expect(operations.execute('db', cyclic)).rejects.toMatchObject({ code: 'token_request_denied' }); expect(sent).toHaveLength(1);
  });

  it('rejects an invalid URL asynchronously', async () => {
    let pending: Promise<unknown> | undefined;
    expect(() => { pending = createTokenWsClient({ auth: 'token', channel: 'ws', token, url: 'not a URL' } as never, () => { throw new Error('platform factory must not run'); }); }).not.toThrow();
    await expect(pending).rejects.toThrow(TypeError);
  });

  it('aborts the client signal on explicit close', async () => {
    const socket = new TestSocket();
    const client = await createTokenWsClient({ auth: 'token', channel: 'ws', token, url: 'wss://example.test' } as never, () => ({ runtime: 'node', requestHttp: async () => { throw new Error('unused'); }, openTokenSocket: async () => socket, close: async () => {} }), async () => { socket.receive({ ok: true, sid: new Uint8Array(32).fill(1), expires_at_ns: 1n }); return socket; });
    const signal = client.terminalController.signal; await client.close(); expect(signal.aborted).toBe(true);
  });

  it('ends pending and future subscription reads with done after terminal close', async () => {
    const socket = new TestSocket();
    const client = await createTokenWsClient({ auth: 'token', channel: 'ws', token, url: 'wss://example.test' } as never, () => ({ runtime: 'node', requestHttp: async () => { throw new Error('unused'); }, openTokenSocket: async () => socket, close: async () => {} }), async () => { socket.receive({ ok: true, sid: new Uint8Array(32).fill(1), expires_at_ns: 1n }); return socket; });
    const pending = client.db('db').runLive(Batch.create().add('live', subscribe({ store: 'main', table: 'items' })));
    socket.receive({ rid: 1, res: numericBatchReply({ '0': grantedResult(7) }) });
    const result = await pending;
    const pendingRead = result.subs.live!.next();
    await client.close();
    await expect(pendingRead).resolves.toBeUndefined(); await expect(result.subs.live!.next()).resolves.toBeUndefined();
  });

  it('rejects admin transaction batches before sending', async () => {
    const socket = new TestSocket();
    const client = await createTokenWsClient({ auth: 'token', channel: 'ws', token, url: 'wss://example.test' } as never, () => ({ runtime: 'node', requestHttp: async () => { throw new Error('unused'); }, openTokenSocket: async () => socket, close: async () => {} }), async () => { socket.receive({ ok: true, sid: new Uint8Array(32).fill(1), expires_at_ns: 1n }); return socket; });
    const opening = client.txBegin('db', 'main');
    socket.receive({ rid: 1, res: numericReply(15, [{ key: 0, value: 3 }, { key: 1, value: 1 }, { key: 2, value: 'snapshot' }]) });
    const opened = await opening;
    // Direct wire assembly exercises the denied administrative operation.
    const forbidden = Batch.create().add('bad', { admin: {} } as never).build();
    await expect(client.txExecute('db', opened.tx_handle, forbidden)).rejects.toMatchObject({ code: 'token_request_denied' });
    expect(socket.frames).toHaveLength(1);
    socket.onSend = (frame) => { const outer = decodeRequestEnvelope(frame); socket.receive({ rid: outer.requestId, res: numericReply(18) }); };
    await client.close();
  });

  it('cleans transactions, subscriptions and cursors on remote terminal close', async () => {
    const socket = new TestSocket();
    const client = await createTokenWsClient({ auth: 'token', channel: 'ws', token, url: 'wss://example.test' } as never, () => ({ runtime: 'node', requestHttp: async () => { throw new Error('unused'); }, openTokenSocket: async () => socket, close: async () => {} }), async () => {
      socket.receive({ ok: true, sid: new Uint8Array(32).fill(1), expires_at_ns: 1n });
      return socket;
    });
    const opening = client.txBegin('db', 'main');
    socket.receive({ rid: 1, res: numericReply(15, [{ key: 0, value: 4 }, { key: 1, value: 1 }, { key: 2, value: 'snapshot' }]) });
    const opened = await opening;
    const pendingLive = client.db('db').runLive(Batch.create().add('live', subscribe({ store: 'main', table: 'items' })));
    socket.receive({ rid: 2, res: numericBatchReply({ '0': grantedResult(9) }) });
    const subscription = (await pendingLive).subs.live!;
    const waitingRead = subscription.next();
    const cursor = client.db('db').cursor(Query.from('items'), 10);
    const frameCount = socket.frames.length;
    socket.onSend = undefined;
    await socket.close(4011);
    await expect(waitingRead).resolves.toBeUndefined();
    await expect(subscription.next()).resolves.toBeUndefined();
    await expect(cursor.next()).resolves.toMatchObject({ done: true });
    await expect(client.txExecute('db', opened.tx_handle, Batch.create().add('read', Query.from('items')).build())).rejects.toMatchObject({ code: 'connection_closed' });
    expect(client.terminalController.signal.aborted).toBe(true);
    expect(socket.frames).toHaveLength(frameCount);
    await client.close();
  });

  it('routes pushes and makes unsubscribe idempotent', async () => {
    const socket = new TestSocket();
    const client = await createTokenWsClient({ auth: 'token', channel: 'ws', token, url: 'wss://example.test' } as never, () => ({ runtime: 'node', requestHttp: async () => { throw new Error('unused'); }, openTokenSocket: async () => socket, close: async () => {} }), async () => {
      socket.receive({ ok: true, sid: new Uint8Array(32).fill(1), expires_at_ns: 1n });
      return socket;
    });
    const failed = client.db('db').runLive(Batch.create().add('first', subscribe({ store: 'main', table: 'items' })).add('second', subscribe({ store: 'main', table: 'items' })));
    socket.receiveRaw(numericPushEnvelope('event', 7, 0, { data: Uint8Array.of(1) }));
    socket.receive({ rid: 1, res: numericBatchReply({ '0': grantedResult(7), '1': grantedResult(8) }) });
    const result = await failed;
    const firstEvent = result.subs.first!.next();
    socket.receiveRaw(numericPushEnvelope('event', 8, 0, { data: Uint8Array.of(2) }));
    await expect(firstEvent).resolves.toMatchObject({ kind: 'event', seq: 0, data: Uint8Array.of(1) });
    await expect(result.subs.second!.next()).resolves.toMatchObject({ kind: 'event', seq: 0, data: Uint8Array.of(2) });
    socket.onSend = (frame) => { const outer = decodeRequestEnvelope(frame); const unsub = (decodeDbRequest(outer.req) as unknown as { batch?: { queries?: { '0'?: { op?: { unsubscribe?: number } } } } }).batch?.queries?.['0']?.op?.unsubscribe; socket.receive({ rid: outer.requestId, res: numericBatchReply({ ...(unsub !== undefined ? { '0': unsubscribedResult(unsub) } : {}) }) }); };
    const unsubscribe = result.subs.first!.unsubscribe();
    expect(result.subs.first!.unsubscribe()).toBe(unsubscribe);
    const unsubscribeRequest = decodeDbRequest(decodeRequestEnvelope(socket.frames[1]!).req) as { op: string; query_version?: number; batch?: { queries: { '0': { op: { variant: string; unsubscribe: number } } } } };
    expect(unsubscribeRequest.batch?.queries['0'].op).toEqual({ variant: 'unsubscribe', unsubscribe: 7 });
    expect(socket.frames.slice(1).map((frame) => decodeDbRequest(decodeRequestEnvelope(frame).req))).toHaveLength(1);
    await unsubscribe;
    await expect(result.subs.first!.next()).resolves.toBeUndefined();
    socket.receiveRaw(numericPushEnvelope('event', 7, 1, { data: Uint8Array.of(3) }));
    const waitingSecond = result.subs.second!.next();
    socket.receiveRaw(numericPushEnvelope('event', 8, 1, { data: Uint8Array.of(4) }));
    await expect(waitingSecond).resolves.toMatchObject({ kind: 'event', seq: 1, data: Uint8Array.of(4) });
    await client.close();
    await expect(result.subs.second!.next()).resolves.toBeUndefined();
  });
  it('returns a stable async iterable iterator', async () => {
    const platform: TokenPlatform = { runtime: 'node', async requestHttp() { throw new Error('unexpected HTTP request'); }, async openTokenSocket() { throw new Error('unused socket factory override expected'); }, async close() {} };
    const socket = new TestSocket();
    const client = await createTokenWsClient({ auth: 'token', channel: 'ws', token, url: 'wss://example.test' } as never, () => platform, async () => { socket.receive({ ok: true, sid: new Uint8Array(32).fill(1), expires_at_ns: 1n }); return socket; });
    const live = client.db('db').runLive(Batch.create().add('live', subscribe({ store: 'main', table: 'items', deliver: 'records' }, { initial: true, fromVersion: 1 })));
    expect(socket.frames).toHaveLength(1);
    socket.receive({ rid: 1, res: numericBatchReply({ '0': grantedResult(7) }) });
    const result = await live; const iterator = result.subs.live![Symbol.asyncIterator]();
    expect(iterator).toBe(result.subs.live![Symbol.asyncIterator]()); expect(iterator[Symbol.asyncIterator]()).toBe(iterator); await client.close();
  });
});
