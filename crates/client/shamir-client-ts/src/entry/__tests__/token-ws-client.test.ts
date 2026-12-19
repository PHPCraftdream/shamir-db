import { describe, expect, it, vi } from 'vitest';
import { WireWriter } from '../../core/support/wire-dict/primitives/writer.js';
import type { WireValue } from '../../core/support/wire-dict/primitives/reader.js';
import {
  mockSessionEnvelope,
  numericPushEnvelope,
  numericPushEnvelopeFromPayload,
} from '../../core/support/wire-dict/__tests__/numeric-envelope.js';
import { decodeTokenBinding, encodeBrowserTokenFrame } from '../../core/protocol/token/ws.js';
import { TokenTransportError } from '../../core/protocol/token/errors.js';
import { ShamirDbError } from '../../core/support/errors.js';
import { VisibilityError } from '../../core/visibility/errors.js';
import { TokenWsLifecycle } from '../ws/token-lifecycle.js';
import type { TokenSocket, TokenSocketCloseEvent } from '../../platform/token/types.js';

class MemorySocket implements TokenSocket {
  sent: Uint8Array[] = [];
  closeCode: number | undefined;
  private message: ((data: Uint8Array) => void) | undefined;
  private early: Uint8Array[] = [];
  private closes: Array<(event: TokenSocketCloseEvent) => void> = [];

  async close(code = 1000): Promise<void> {
    this.closeCode = code;
    for (const handler of this.closes) handler({ code, reason: '', wasClean: true });
  }

  send(data: Uint8Array): void { this.sent.push(data); }

  onMessage(handler: (data: Uint8Array) => void): void {
    this.message = handler;
    for (const frame of this.early.splice(0)) handler(frame);
  }

  onClose(handler: (event: TokenSocketCloseEvent) => void): void { this.closes.push(handler); }

  receive(value: unknown): void {
    const frame = mockSessionEnvelope(value) ?? numericBinding(true, 9n);
    if (this.message) this.message(frame);
    else this.early.push(frame);
  }

  /** Feed RAW post-auth envelope bytes, unencoded. */
  receiveRaw(data: Uint8Array): void {
    if (this.message) this.message(data);
    else this.early.push(data);
  }
}

const sid = new Uint8Array(32).fill(7);
function numericBytes(value: WireValue): Uint8Array {
  const writer = new WireWriter();
  writer.writeValue(value);
  return writer.finish();
}
function numericBinding(ok: boolean, expiresAtNs: WireValue, extra = false): Uint8Array {
  const fields: Array<{ key: string; value: WireValue }> = [{ key: 'ok', value: ok }, { key: 'sid', value: sid }, { key: 'expires_at_ns', value: expiresAtNs }];
  if (extra) fields.push({ key: 'extra', value: true });
  return numericBytes({ entries: fields });
}
function numericReply(kind: number, fields: Array<{ key: number; value: WireValue }> = []): Uint8Array {
  // Unit roots such as Pong are a bare numeric variant id, not an enum map.
  return numericBytes(fields.length === 0 ? kind : { entries: [{ key: kind, value: { entries: fields } }] });
}
function txOpenedReply(id: number): Uint8Array {
  return numericReply(15, [{ key: 0, value: id }, { key: 1, value: 1 }, { key: 2, value: 'snapshot' }]);
}
function grantedBatchReply(results: Record<string, number>): Uint8Array {
  const slots: Record<string, WireValue> = {};
  for (const [alias, sub] of Object.entries(results)) {
    slots[alias] = { entries: [{ key: 1, value: [] }, { key: 4, value: { entries: [{ key: 9, value: { entries: [{ key: 0, value: true }, { key: 1, value: 1 }, { key: 2, value: sub }] } }] } }] };
  }
  const batch = { entries: [{ key: 0, value: 1 }, { key: 1, value: { entries: Object.entries(slots).map(([key, value]) => ({ key, value })) } }, { key: 2, value: [] }, { key: 4, value: 1 }] };
  return numericBytes({ entries: [{ key: 3, value: { entries: [{ key: 0, value: batch }] } }] });
}
const connect = (socket: MemorySocket) => TokenWsLifecycle.connect(
  new URL('wss://localhost/'),
  {} as never,
  undefined,
  0,
  35_000,
  async () => {
    socket.receive({ ok: true, sid, expires_at_ns: 9n });
    return socket;
  },
);

describe('token websocket codec and lifecycle', () => {
  it('validates bindings and canonical browser token framing', () => {
    const token = `shk1.${'A'.repeat(22)}.${'A'.repeat(43)}`;
    expect(decodeTokenBinding(numericBinding(true, 12n)).expiresAtNs).toBe(12n);
    expect(() => decodeTokenBinding(numericBinding(false, 12n))).toThrow();
    expect(decodeTokenBinding(numericBytes({ entries: [{ key: 'ok', value: true }, { key: 'sid', value: new Uint8Array(32).fill(1) }, { key: 'expires_at_ns', value: 12n }] }))).toEqual({ sid: new Uint8Array(32).fill(1), expiresAtNs: 12n });
    expect(() => decodeTokenBinding(numericBinding(true, 0n))).toThrow();
    expect(() => decodeTokenBinding(numericBinding(true, 12.5))).toThrow();
    expect(() => decodeTokenBinding(numericBinding(true, 12n, true))).toThrow();
    expect(encodeBrowserTokenFrame(token).byteLength).toBeLessThanOrEqual(256);
    expect(() => encodeBrowserTokenFrame('tkn_' + 'a'.repeat(67))).toThrow();
  });

  it('binds an early frame, returns sid copies and correlates responses', async () => {
    const socket = new MemorySocket();
    const lifecycle = await connect(socket);
    const copy = lifecycle.sid;
    copy.fill(0);
    expect(lifecycle.sid).toEqual(sid);

    const first = lifecycle.request({ op: 'tx_begin', db: 'db', repo: 'main', query_version: 4 });
    const second = lifecycle.request({ op: 'tx_begin', db: 'db', repo: 'main', query_version: 4 });
    const responseFields: Array<{ key: number; value: WireValue }> = [
      { key: 0, value: 1 },
      { key: 1, value: 1 },
      { key: 2, value: 'snapshot' },
    ];
    const secondFields = responseFields.map((field) => field.key === 0 ? { key: 0, value: 2 } : field);
    socket.receive({ rid: 99, res: numericReply(15, responseFields.map((field) => field.key === 0 ? { key: 0, value: 99 } : field)) });
    socket.receive({ rid: undefined, res: numericReply(0) });
    socket.receive({ rid: 2, res: numericReply(15, secondFields) });
    socket.receive({ rid: 1, res: numericReply(15, responseFields) });

    await expect(second).resolves.toMatchObject({ tx_handle: 2 });
    await expect(first).resolves.toMatchObject({ tx_handle: 1 });
    await lifecycle.close();
  });

  it('treats an unsolicited rid-less error as fatal and closes with 1002', async () => {
    const socket = new MemorySocket();
    const lifecycle = await connect(socket);
    const terminal: Error[] = [];
    lifecycle.onTerminal((error) => terminal.push(error));
    const ping = lifecycle.request({ op: 'ping' });
    socket.receive({ error: 'rate_limited' });
    await expect(ping).rejects.toMatchObject({ code: 'protocol_error' });
    expect(terminal).toHaveLength(1);
    expect(terminal[0]).toMatchObject({ code: 'protocol_error' });
    expect(socket.closeCode).toBe(1002);
    expect(lifecycle.sid).toHaveLength(0);
  });
  it('connects in browser mode and preserves local pre-binding failure codes', async () => {
    const token = {} as never;
    const localError = new TokenTransportError('invalid_request', 'local invalid URL');
    await expect(TokenWsLifecycle.connect(new URL('ws://remote.example/'), token, undefined, 0, 10, () => { throw localError; }, true)).rejects.toBe(localError);

    const socket = new MemorySocket();
    const timeout = TokenWsLifecycle.connect(new URL('wss://localhost/'), token, undefined, 1, 10, async () => socket, true);
    await expect(timeout).rejects.toMatchObject({ code: 'client_timeout' });

    const controller = new AbortController();
    const abortSocket = new MemorySocket();
    const aborting = TokenWsLifecycle.connect(new URL('wss://localhost/'), token, controller.signal, 0, 10, async () => abortSocket, true);
    controller.abort();
    await expect(aborting).rejects.toMatchObject({ code: 'client_aborted' });

    const rejectedSocket = new MemorySocket();
    const rejected = TokenWsLifecycle.connect(new URL('wss://localhost/'), token, undefined, 0, 10, async () => {
      setTimeout(() => { void rejectedSocket.close(4000); }, 0);
      return rejectedSocket;
    }, true);
    await expect(rejected).rejects.toMatchObject({ code: 'authentication_failed' });
  });
  it('routes pushes and clears the handler after close', async () => {
    const socket = new MemorySocket();
    const lifecycle = await connect(socket);
    const subscription = { terminate: vi.fn() };
    const handler = vi.fn();
    lifecycle.registerSubscription(4, subscription, handler);
    socket.receiveRaw(numericPushEnvelope('ready', 4, 0));
    expect(handler).toHaveBeenCalledWith({ push: 'ready', sub: 4, seq: 0 });

    await lifecycle.close();
    expect(subscription.terminate).toHaveBeenCalledTimes(1);
    lifecycle.unregisterSubscription(4);
    expect(() => socket.receiveRaw(numericPushEnvelope('ready', 4, 1))).not.toThrow();
    expect(handler).toHaveBeenCalledTimes(1);
  });

  it('rejects wrapped application errors and preserves visibility timeout metadata', async () => {
    const socket = new MemorySocket();
    const lifecycle = await connect(socket);
    const transportFailure = lifecycle.request({ op: 'ping' });
    // Numeric WireFault (FK1 §15): member 0 is the NUMERIC code, member 1
    // is forbidden — there is no server text. invalid_request (0) is also
    // a token-transport code, so it maps to the sanitized transport error.
    socket.receive({ rid: 1, res: numericReply(14, [{ key: 0, value: 0 }]) });
    await expect(transportFailure).rejects.toMatchObject({ code: 'invalid_request' });

    const applicationFailure = lifecycle.request({ op: 'ping' });
    // tx_conflict is wire code 15: a plain db fault, message-less.
    socket.receive({ rid: 2, res: numericReply(14, [{ key: 0, value: 15 }]) });
    await expect(applicationFailure).rejects.toBeInstanceOf(ShamirDbError);
    await expect(applicationFailure).rejects.toMatchObject({ code: 'tx_conflict', detail: 'Remote application error' });
    expect(lifecycle.sid).toEqual(sid);

    const visibilityFailure = lifecycle.request({ op: 'ping' });
    socket.receive({ rid: 3, res: numericReply(2, [{ key: 0, value: 'as_of_visibility_timeout' }, { key: 1, value: 'hidden detail' }, { key: 2, value: 12 }, { key: 3, value: 9 }, { key: 4, value: 10 }]) });
    await expect(visibilityFailure).rejects.toBeInstanceOf(VisibilityError);
    await expect(visibilityFailure).rejects.toMatchObject({ code: 'as_of_visibility_timeout', requested: 12n, visible_through: 9n, blocking_version: 10n, detail: 'Visibility wait timed out' });
    expect(lifecycle.sid).toEqual(sid);
    await lifecycle.close();
  });

  it('preserves application errors and terminates malformed replies', async () => {
    const socket = new MemorySocket();
    const lifecycle = await connect(socket);
    const limited = lifecycle.request({ op: 'ping' });
    socket.receive({ rid: 1, error: 'rate_limited' });
    await expect(limited).rejects.toMatchObject({ code: 'rate_limited' });
    expect(lifecycle.sid).toEqual(sid);

    const bad = lifecycle.request({ op: 'ping' });
    socket.receive({ rid: 2, res: numericBytes([]) });
    await expect(bad).rejects.toBeInstanceOf(TokenTransportError);
    expect(lifecycle.sid).toHaveLength(0);
  });
  it('cleans aborted requests and leaves zero timeout unbounded', async () => {
    const socket = new MemorySocket();
    const lifecycle = await connect(socket);
    const abort = new AbortController();
    const pending = lifecycle.request({ op: 'ping' }, { signal: abort.signal });
    abort.abort();
    await expect(pending).rejects.toMatchObject({ code: 'client_aborted' });
    const noTimeout = lifecycle.request({ op: 'ping' }, { timeoutMs: 0 });
    socket.receive({ rid: 2, res: numericReply(0) });
    await noTimeout;
    await lifecycle.close();
  });
});

describe('token websocket numeric push demux (report 451 §3, lane 3)', () => {
  const hexToBytes = (s: string): Uint8Array =>
    Uint8Array.from((s.match(/.{2}/g) as string[]).map((h) => parseInt(h, 16)));

  // Frozen lane-1 literals (envelope_tests.rs), re-verified by decoder.
  const NUMERIC_EVENT_HEX = '8400000101020203c403010203';
  const NUMERIC_GAP_HEX = '840001010102640432';
  const NUMERIC_CLOSED_SAME_SEQ_HEX = '83000401010264';
  const NUMERIC_ROUTING_WIDTH_HEX = '83000301cf002000000000000102cfffffffffffffffff';

  it('routes raw numeric push bytes by exact sub, bigints exact', async () => {
    const socket = new MemorySocket();
    const lifecycle = await connect(socket);
    const seen: Array<{ push: string; sub: unknown; seq: unknown; gap_at?: unknown }> = [];
    lifecycle.registerSubscription(1, { terminate: () => undefined }, (push) => seen.push({ push: push.push, sub: push.sub, seq: push.seq, gap_at: push.gap_at }));
    lifecycle.registerSubscription(9007199254740993n, { terminate: () => undefined }, (push) => seen.push({ push: push.push, sub: push.sub, seq: push.seq, gap_at: push.gap_at }));
    socket.receiveRaw(numericPushEnvelopeFromPayload(hexToBytes(NUMERIC_EVENT_HEX)));
    socket.receiveRaw(numericPushEnvelopeFromPayload(hexToBytes(NUMERIC_ROUTING_WIDTH_HEX)));
    expect(seen).toEqual([
      { push: 'event', sub: 1, seq: 2, gap_at: undefined },
      { push: 'ready', sub: 9007199254740993n, seq: 0xffff_ffff_ffff_ffffn, gap_at: undefined },
    ]);
    await lifecycle.close();
  });

  it('buffers early pushes and flushes FIFO on register, before and after ack', async () => {
    const socket = new MemorySocket();
    const lifecycle = await connect(socket);
    // Early pushes for sub 3 BEFORE registration (event seq 2, gap seq 100).
    socket.receiveRaw(numericPushEnvelope('event', 3, 2, { data: hexToBytes('010203') }));
    socket.receiveRaw(numericPushEnvelopeFromPayload(hexToBytes('840001010302640432')));
    const pending = lifecycle.request({ op: 'ping' });
    socket.receive({ rid: 1, res: numericReply(0) });
    await pending; // ack AFTER the early pushes — nothing lost
    const seen: number[] = [];
    lifecycle.registerSubscription(3, { terminate: () => undefined }, (push) => seen.push(push.seq as number));
    expect(seen).toEqual([2, 100]); // FIFO, gap retained
    await lifecycle.close();
  });

  it('a malformed numeric frame terminates the session with protocol_error', async () => {
    const socket = new MemorySocket();
    const lifecycle = await connect(socket);
    const terminal: Error[] = [];
    lifecycle.onTerminal((error) => terminal.push(error));
    socket.receiveRaw(numericPushEnvelopeFromPayload(hexToBytes('83000501010202'))); // unknown kind 5
    expect(terminal).toHaveLength(1);
    expect(terminal[0]).toMatchObject({ code: 'protocol_error' });
    await lifecycle.close().catch(() => undefined);
  });

  it('a failed ack never purges another pending subscription queue', async () => {
    const socket = new MemorySocket();
    const lifecycle = await connect(socket);
    // Early queue for sub 5 (Event, kind 0, seq 2, data bin) while sub 3's
    // request later fails — built by the same encoder the demux decodes.
    socket.receiveRaw(numericPushEnvelope('event', 5, 2, { data: hexToBytes('010203') }));
    const failing = lifecycle.request({ op: 'ping' });
    socket.receive({ rid: 1, error: 'rate_limited' });
    await expect(failing).rejects.toMatchObject({ code: 'rate_limited' });
    const seen: number[] = [];
    lifecycle.registerSubscription(5, { terminate: () => undefined }, (push) => seen.push(push.seq as number));
    expect(seen).toEqual([2]); // sub 5's queue untouched by the failed ack
    await lifecycle.close();
  });

  it('Gap buffered before the terminal flushes BEFORE the terminal (no lost Gap)', async () => {
    const socket = new MemorySocket();
    const lifecycle = await connect(socket);
    socket.receiveRaw(numericPushEnvelopeFromPayload(hexToBytes(NUMERIC_GAP_HEX)));
    socket.receiveRaw(numericPushEnvelopeFromPayload(hexToBytes(NUMERIC_CLOSED_SAME_SEQ_HEX)));
    const order: string[] = [];
    lifecycle.registerSubscription(1, {
      terminate: () => undefined,
    }, (push) => { order.push(push.push); });
    // Both queued frames flush in order; the terminal may stop further
    // flushing but must not erase the Gap that precedes it.
    expect(order[0]).toBe('gap');
    await lifecycle.close();
  });

  it('disconnect tears down subscriptions, handlers and early queues', async () => {
    const socket = new MemorySocket();
    const lifecycle = await connect(socket);
    socket.receiveRaw(numericPushEnvelopeFromPayload(hexToBytes(NUMERIC_EVENT_HEX))); // early, sub 1
    const terminated: boolean[] = [];
    const seen: number[] = [];
    lifecycle.registerSubscription(1, { terminate: () => { terminated.push(true); } }, (push) => seen.push(push.seq as number));
    expect(seen).toHaveLength(1);
    await lifecycle.close();
    expect(terminated).toHaveLength(1);
    // After termination a late push must not resurrect anything.
    expect(() => socket.receiveRaw(numericPushEnvelopeFromPayload(hexToBytes(NUMERIC_EVENT_HEX)))).not.toThrow();
    expect(seen).toHaveLength(1);
  });
});
