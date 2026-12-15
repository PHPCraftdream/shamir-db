/**
 * Hostile-input tests for the token WebSocket dispatch: the binding frame
 * a real `TokenWsLifecycle.connect` takes, and the response/push frames the
 * lifecycle's `receive` dispatches. Seeds come only from `framing.encode`.
 * Oracles: typed `TokenTransportError` outcomes, never a synchronous throw,
 * never a hang; a fresh valid peer still binds and answers.
 */

import { describe, expect, it } from 'vitest';
import type { TokenSocket } from '../../../../../platform/token/types.js';
import { TokenWsLifecycle } from '../../../../../entry/ws/token-lifecycle.js';
import { ApiToken } from '../../../../../entry/api-token.js';
import { TokenTransportError } from '../../../../../core/protocol/token/errors.js';
import { encodeDbResponse } from '../../../../../core/support/wire-dict/root/response.js';
import { decodeDbReply } from '../../../../../core/support/wire-dict/adapters/impl/c4d/bridge/db-bridge.js';
import { encode, decode } from '../../../../../core/protocol/framing.js';
import {
  decodePushEnvelope,
  decodeResponseEnvelope,
  decodeSessionEnvelope,
  ROLE_PUSH,
} from '../../../../../core/support/wire-dict/adapters/impl/c4d/session-envelope.js';
import {
  numericPushEnvelope,
  numericResponseEnvelope,
} from '../../../../../core/support/wire-dict/__tests__/numeric-envelope.js';
import {
  assertCountCorpus,
  assertTyped,
  byteMutants,
  countMutants,
  failCase,
  isLibraryRefusal,
  outcome,
  prefixMutants,
  randomMutants,
  withDiagnostics,
} from './harness.js';

const TOKEN = 'shk1.AAAAAAAAAAAAAAAAAAAAAA.AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA';

class FakeTokenSocket {
  sent: Uint8Array[] = [];
  closed = false;
  closeCode: number | undefined;
  private messageHandler: ((bytes: Uint8Array) => void) | undefined;
  private closeHandler: ((event: { code: number; reason: string }) => void) | undefined;
  // Bytes that arrive BEFORE the lifecycle's async connect factory has
  // registered the message handler are buffered and replayed on registration,
  // so the binding frame can never be silently dropped.
  private pending: Uint8Array[] = [];
  send(bytes: Uint8Array): void {
    this.sent.push(bytes);
  }
  onMessage(handler: (bytes: Uint8Array) => void): void {
    this.messageHandler = handler;
    const queued = this.pending;
    this.pending = [];
    for (const b of queued) handler(b);
  }
  onClose(handler: (event: { code: number; reason: string }) => void): void {
    this.closeHandler = handler;
  }
  close(code = 1000, _reason = ''): Promise<void> {
    if (this.closed) return Promise.resolve();
    this.closed = true;
    this.closeCode = code;
    this.closeHandler?.({ code, reason: '' });
    return Promise.resolve();
  }
  deliver(bytes: Uint8Array): void {
    if (this.messageHandler) this.messageHandler(bytes);
    else this.pending.push(bytes);
  }
}

function freshPeer(): { socket: FakeTokenSocket; pending: Promise<TokenWsLifecycle> } {
  const socket = new FakeTokenSocket();
  // Production passes a real branded ApiToken (TokenWsConnectOptions['token']).
  const pending = TokenWsLifecycle.connect(
    new URL('wss://t.test/shamir/v1/ws'),
    ApiToken.from(TOKEN),
    undefined,
    1000,
    5000,
    async () => socket as unknown as TokenSocket,
  );
  return { socket, pending };
}

/** Producer seed: the binding frame shape the lifecycle dispatches on. */
function bindingSeed(): Uint8Array {
  return encode({ ok: true, sid: new Uint8Array(32).fill(7), expires_at_ns: 1830000000000000000n });
}

function assertTokenTyped(label: string, bytes: Uint8Array, error: unknown, offset?: number, byte?: number): void {
  assertTyped(label, bytes, error, offset, byte);
  // A library refusal (DecodeError / DataView RangeError from @msgpack/msgpack,
  // see the sibling lane predicate in harness.ts) is an accepted typed outcome;
  // everything else must still be module-specific TokenTransportError.
  if (isLibraryRefusal(error)) return;
  if (!(error instanceof TokenTransportError)) {
    throw new Error(
      `FAIL ${label}` +
        (offset !== undefined ? ` offset=${offset}` : '') +
        (byte !== undefined ? ` byte=0x${byte.toString(16)}` : '') +
        ` input=${Buffer.from(bytes).toString('hex').slice(0, 256)}: expected TokenTransportError, got ${String(error)}`,
    );
  }
}

/**
 * A genuine refusal: typed TokenTransportError AND provably not the caller's
 * own connect/request budget firing (client_timeout / first_frame_timeout
 * would masquerade as a peer refusal).
 */
function assertRefusalNotTimeout(
  label: string,
  bytes: Uint8Array,
  error: unknown,
  offset?: number,
  byte?: number,
): void {
  assertTokenTyped(label, bytes, error, offset, byte);
  // This oracle's specific path stays TokenTransportError-only: a library
  // refusal accepted by assertTokenTyped is not a "genuine refusal" here.
  if (!(error instanceof TokenTransportError)) {
    failCase(label, bytes, `expected TokenTransportError refusal, got ${String(error)}`, offset, byte);
  }
  const e = error as TokenTransportError;
  if (e.code === 'client_timeout' || e.code === 'first_frame_timeout' || e.message.includes('timed out')) {
    failCase(label, bytes, 'caller timeout masquerading as refusal', offset, byte);
  }
}

/** Proper TypeScript guard for a caller response value before `encode`. */
function assertCallerRecord(
  label: string,
  bytes: Uint8Array,
  value: unknown,
  offset?: number,
  byte?: number,
): Record<string, unknown> {
  if (value === null || typeof value !== 'object' || Array.isArray(value)) {
    failCase(label, bytes, `caller response is not a record: ${String(value)}`, offset, byte);
  }
  return value as Record<string, unknown>;
}

describe('token WS lifecycle dispatch under hostile peer frames', () => {
  it('control: fresh fake peer, valid binding frame binds the lifecycle', async () => {
    const { socket, pending } = freshPeer();
    socket.deliver(bindingSeed());
    const lifecycle = await pending;
    expect(lifecycle.sid.length).toBe(32);
    await lifecycle.close();
  });

  it('every single-byte replacement of the binding frame ends in protocol_error or binds differently', async () => {
    const seed = bindingSeed();
    const mutants = byteMutants(seed);
    // The mutation space must actually be exercised: an empty mutant list
    // would make the resolved-count oracle vacuous.
    expect(mutants.length).toBeGreaterThan(0);
    let cases = 0;
    let accepted = 0;
    for (const m of mutants) {
      const { socket, pending } = freshPeer();
      const o = await outcome(async () => {
        const p = pending.catch((e) => {
          throw e;
        });
        socket.deliver(m.bytes);
        return p;
      }, m.name, 2000, m.bytes, m.offset, m.byte);
      let bound: TokenWsLifecycle | undefined;
      withDiagnostics(m.name, m.bytes, m.offset, m.byte, () => {
        if (o.kind === 'rejected') {
          assertRefusalNotTimeout(m.name, m.bytes, o.error, m.offset, m.byte);
        } else if (o.kind === 'resolved') {
          accepted++;
          const lifecycle = o.value as TokenWsLifecycle;
          const mut = decode(m.bytes) as Record<string, unknown>;
          expect(decode(encode(mut))).toEqual(mut);
          expect(mut).not.toEqual(decode(seed));
          expect(lifecycle.sid).toHaveLength(32);
          expect(lifecycle.expiresAtNs).toBeGreaterThan(0n);
          // Compare lifecycle state to the ACTUAL decoded mutated binding
          // fields (typed bytes / bigint equality), not just shape bounds.
          if (mut.sid instanceof Uint8Array) {
            expect(lifecycle.sid).toEqual(mut.sid);
          }
          if (typeof mut.expires_at_ns === 'bigint') {
            expect(lifecycle.expiresAtNs).toBe(mut.expires_at_ns);
          }
          bound = lifecycle;
        } else {
          throw new Error(`HANG ${m.name}`);
        }
      });
      // Async close is awaited, never fire-and-forget.
      if (bound !== undefined) await bound.close().catch(() => undefined);
      cases++;
    }
    expect(cases).toBe(mutants.length);
    expect(accepted).toBeGreaterThan(0);
  });

  it('empty and proper prefixes of the binding frame reject typed', async () => {
    const seed = bindingSeed();
    const mutants = prefixMutants(seed);
    let cases = 0;
    for (const m of mutants) {
      const { socket, pending } = freshPeer();
      const o = await outcome(async () => {
        const p = pending;
        socket.deliver(m.bytes);
        return p;
      }, m.name, 2000, m.bytes, m.offset, m.byte);
      withDiagnostics(m.name, m.bytes, m.offset, m.byte, () => {
        expect(o.kind).toBe('rejected');
        assertRefusalNotTimeout(m.name, m.bytes, (o as { error: unknown }).error, m.offset, m.byte);
      });
      cases++;
    }
    expect(cases).toBe(mutants.length);
  });

  it('msgpack header count rewrites of the binding frame reject with protocol_error', async () => {
    const seed = bindingSeed();
    const mutants = countMutants(seed);
    // Corpus is exactly the representable mutations, each a real change.
    assertCountCorpus(seed, mutants, 3);
    let cases = 0;
    for (const m of mutants) {
      const { socket, pending } = freshPeer();
      const o = await outcome(async () => {
        const p = pending;
        socket.deliver(m.bytes);
        return p;
      }, m.name, 2000, m.bytes, m.offset, m.byte);
      withDiagnostics(m.name, m.bytes, m.offset, m.byte, () => {
        expect(o.kind).toBe('rejected');
        assertRefusalNotTimeout(m.name, m.bytes, (o as { error: unknown }).error, m.offset, m.byte);
      });
      cases++;
    }
    expect(cases).toBe(mutants.length);
  });

  it('64 pseudo-random binding frames reject typed', async () => {
    const mutants = randomMutants(bindingSeed(), 64, 0x4d2c9b);
    let cases = 0;
    for (const m of mutants) {
      const { socket, pending } = freshPeer();
      const o = await outcome(async () => {
        const p = pending;
        socket.deliver(m.bytes);
        return p;
      }, m.name, 2000, m.bytes, m.offset);
      withDiagnostics(m.name, m.bytes, m.offset, undefined, () => {
        if (o.kind === 'rejected') assertRefusalNotTimeout(m.name, m.bytes, o.error, m.offset);
        else if (o.kind === 'hang') throw new Error(`HANG ${m.name}`);
      });
      cases++;
    }
    expect(cases).toBe(mutants.length);
  });

  it('hostile response frames settle the pending request typed or terminate the lifecycle typed', async () => {
    const seed = numericResponseEnvelope(1, new Uint8Array([9]));
    // Control: the REAL api_token_revoked reply reaches the fake peer's request path and the
    // caller resolves with the decoded nested res.
    {
      const { socket, pending } = freshPeer();
      socket.deliver(bindingSeed());
      const lifecycle = await pending;
      const req = lifecycle.request({ op: 'ping' }, { timeoutMs: 1500 });
      socket.deliver(seed);
      await expect(req).resolves.toEqual(decodeDbReply(decodeResponseEnvelope(seed).res));
      await lifecycle.close().catch(() => undefined);
    }
    const mutants = byteMutants(seed);
    const pongMutation = mutants.find((m) => m.offset === seed.length - 1 && m.byte === 0);
    expect(pongMutation).toBeDefined();
    if (!pongMutation) throw new Error('missing final-byte zero mutation');
    expect(pongMutation.name).toBe(`byte@${seed.length - 1}=0x0`);
    const pongBody = decodeDbReply(decodeResponseEnvelope(pongMutation.bytes).res);
    expect(pongBody).toEqual(decodeDbReply(Uint8Array.of(0)));
    const seedRes = assertCallerRecord(
      'seed',
      seed,
      decodeDbReply(decodeResponseEnvelope(seed).res),
    );
    let cases = 0;
    let accepted = 0;
    let pongMutationAccepted = false;
    let unrouted = 0;
    let refused = 0;
    for (const m of mutants) {
      const { socket, pending } = freshPeer();
      socket.deliver(bindingSeed());
      const lifecycle = await pending;
      let terminalErr: Error | undefined;
      lifecycle.onTerminal((e) => {
        terminalErr = e;
      });
      const request = outcome(() => lifecycle.request({ op: 'ping' }, { timeoutMs: 1500 }), m.name, 2000, m.bytes, m.offset, m.byte);
      socket.deliver(m.bytes);
      // Known valid producer-created reply for the SAME pending request: a
      // byte mutation may change `rid` and leave the request unrouted; the
      // caller then settles on this fallback — a caller timeout is never an
      // allowed pass.
      socket.deliver(seed);
      const o = await request;
      let mutRes: unknown;
      try {
        mutRes = decodeDbReply(decodeResponseEnvelope(m.bytes).res);
      } catch {
        mutRes = undefined;
      }
      withDiagnostics(m.name, m.bytes, m.offset, m.byte, () => {
        if (o.kind === 'resolved') {
          const value = assertCallerRecord(m.name, m.bytes, o.value, m.offset, m.byte);
          // Caller-level oracle: the resolved value equals the decoded nested
          // `res` OF THE MUTATED envelope (routed) or the clean fallback
          // (unrouted), survives a stable round-trip, and is never a partial
          // mutant — never an envelope-vs-value compare.
          expect(decode(encode({ ...value }))).toEqual(value);
          try {
            expect(value).toEqual(mutRes);
            expect(value).not.toEqual(seedRes);
            if (m === pongMutation) {
              expect(value).toEqual(pongBody);
              pongMutationAccepted = true;
            }
            accepted++;
          } catch {
            // Not the mutant's own value: must be the clean fallback reply.
            expect(value).toEqual(seedRes);
            unrouted++;
          }
        } else if (o.kind === 'rejected') {
          // The caller's own request budget must NEVER stand in for a peer
          // refusal: a client_timeout here is a hard failure.
          if (o.error instanceof TokenTransportError && o.error.code === 'client_timeout') {
            failCase(m.name, m.bytes, 'caller timeout: unrouted frame must settle on the fallback, never a budget pass', m.offset, m.byte);
          }
          refused++;
          assertTokenTyped(m.name, m.bytes, o.error, m.offset, m.byte);
          // A protocol-error refusal must have terminated the lifecycle
          // synchronously; timeout refusals leave it alive.
          if ((o.error as { code?: string }).code === 'protocol_error') {
            expect(terminalErr).toBeInstanceOf(TokenTransportError);
          }
        } else {
          throw new Error(`HANG ${m.name}`);
        }
      });
      await lifecycle.close().catch(() => undefined);
      cases++;
    }
    expect(accepted).toBeGreaterThan(0);
    expect(pongMutationAccepted).toBe(true);
    expect(accepted + unrouted + refused).toBe(mutants.length);
    expect(cases).toBe(mutants.length);
  });

  it('unknown numeric response id is ignored while the matching response resolves the request', async () => {
    const { socket, pending } = freshPeer();
    socket.deliver(bindingSeed());
    const lifecycle = await pending;
    const request = lifecycle.request({ op: 'ping' }, { timeoutMs: 1500 });
    // Unknown rid gets a valid api_token_revoked body, distinct from the
    // matching rid's valid Pong. If it consumes the waiter, this resolves revoked.
    socket.deliver(numericResponseEnvelope(9999, new Uint8Array([9])));
    socket.deliver(numericResponseEnvelope(1, new Uint8Array([0])));
    await expect(request).resolves.toEqual(decodeDbReply(new Uint8Array([0])));
    await lifecycle.close().catch(() => undefined);
  });

  it('msgpack header count rewrites of a response frame settle the request typed', async () => {
    const seed = numericResponseEnvelope(1, encodeDbResponse({ kind: 'pong' }));
    const seedRes = assertCallerRecord(
      'seed',
      seed,
      decodeDbReply(decodeResponseEnvelope(seed).res),
    );
    const mutants = countMutants(seed);
    // Corpus is exactly the representable mutations, each a real change.
    assertCountCorpus(seed, mutants, 3);
    let cases = 0;
    let unrouted = 0;
    let refused = 0;
    for (const m of mutants) {
      const { socket, pending } = freshPeer();
      socket.deliver(bindingSeed());
      const lifecycle = await pending;
      const request = outcome(() => lifecycle.request({ op: 'ping' }, { timeoutMs: 1500 }), m.name, 2000, m.bytes, m.offset, m.byte);
      socket.deliver(m.bytes);
      // Fallback rule: if the count rewrite changes the decoded `rid`, the
      // caller settles on the clean fallback reply — never on a timeout.
      socket.deliver(seed);
      const o = await request;
      withDiagnostics(m.name, m.bytes, m.offset, m.byte, () => {
        if (o.kind === 'resolved') {
          // A count mutant must never be accepted as a valid response: the
          // caller settles either typed (refusal) or on the clean fallback.
          const value = assertCallerRecord(m.name, m.bytes, o.value, m.offset, m.byte);
          expect(value).toEqual(seedRes);
          unrouted++;
        } else if (o.kind === 'rejected') {
          if (o.error instanceof TokenTransportError && o.error.code === 'client_timeout') {
            failCase(m.name, m.bytes, 'caller timeout: budget must never stand in for a refusal', m.offset, m.byte);
          }
          refused++;
          assertTokenTyped(m.name, m.bytes, o.error, m.offset, m.byte);
        } else {
          throw new Error(`HANG ${m.name}`);
        }
      });
      await lifecycle.close().catch(() => undefined);
      cases++;
    }
    expect(unrouted + refused).toBe(mutants.length);
    expect(cases).toBe(mutants.length);
  });

  /**
   * Push dispatch (token-lifecycle.ts:94-105): a valid push for a REGISTERED
   * matching sub calls the handler synchronously; a valid push for an
   * UNKNOWN sub is buffered and replayed by a LATE subscription; a frame
   * without a recognized push/rid is ignored and the lifecycle stays live;
   * a malformed push terminates with a typed TokenTransportError. Exactly
   * three outcomes per mutated case — handler-called, buffered/ignored
   * without terminal, or typed terminal — each proven uniquely.
   */
  it('hostile push frames call the handler, buffer or ignore without terminal, or terminate typed', async () => {
    const seed = numericPushEnvelope('event', 0, 1, { data: new Uint8Array([1, 2]) });
    const seedPush = decodePushEnvelope(seed);
    const seedDecoded = {
      push: seedPush.kind,
      sub: seedPush.sub,
      seq: seedPush.seq,
      ...(seedPush.data !== undefined ? { data: seedPush.data } : {}),
    };
    // Producer frames for the three outcome controls (never hand-typed bytes).
    const pushSub1 = numericPushEnvelope('ready', 1, 0);
    const ignoredFrame = numericResponseEnvelope(9999, encodeDbResponse({ kind: 'pong' }));
    const malformedPush = numericPushEnvelope('ready', 1, 0);
    malformedPush[4] = 5; // unknown push kind tag inside the role-3 envelope
    const mutants = byteMutants(seed);
    let handlerCalled = 0;
    let bufferedOrIgnored = 0;
    let terminal = 0;
    // Control (a) handler-called: the unmutated producer seed push reaches
    // the registered sub0 handler synchronously.
    {
      const { socket, pending } = freshPeer();
      socket.deliver(bindingSeed());
      const lifecycle = await pending;
      const seen: unknown[] = [];
      lifecycle.registerSubscription(0, { terminate() {} }, (push) => seen.push(push));
      socket.deliver(seed);
      expect(seen).toHaveLength(1);
      expect((seen[0] as { push: string }).push).toBe('event');
      expect((seen[0] as { sub: number }).sub).toBe(0);
      await lifecycle.close().catch(() => undefined);
    }
    // Control (b) buffered: a valid producer push for sub1 arrives BEFORE
    // registration and is replayed by a LATE subscription, without terminal.
    {
      const { socket, pending } = freshPeer();
      socket.deliver(bindingSeed());
      const lifecycle = await pending;
      let terminalErr: Error | undefined;
      lifecycle.onTerminal((e) => {
        terminalErr = e;
      });
      socket.deliver(pushSub1);
      const seen: unknown[] = [];
      lifecycle.registerSubscription(1, { terminate() {} }, (push) => seen.push(push));
      expect(seen).toHaveLength(1);
      expect((seen[0] as { push: string }).push).toBe('ready');
      expect(terminalErr).toBeUndefined();
      await lifecycle.close().catch(() => undefined);
    }
    // Control (b) ignored: a producer frame with no `push` and an unknown
    // rid is ignored without terminal; the lifecycle stays live, proven by
    // the valid producer seed push still reaching the sub0 handler.
    {
      const { socket, pending } = freshPeer();
      socket.deliver(bindingSeed());
      const lifecycle = await pending;
      let terminalErr: Error | undefined;
      lifecycle.onTerminal((e) => {
        terminalErr = e;
      });
      const seen: unknown[] = [];
      lifecycle.registerSubscription(0, { terminate() {} }, (push) => seen.push(push));
      socket.deliver(ignoredFrame);
      expect(terminalErr).toBeUndefined();
      socket.deliver(seed);
      expect(seen).toHaveLength(1);
      await lifecycle.close().catch(() => undefined);
    }
    // Control (c) typed terminal: a crafted producer-object push frame with
    // an unknown push kind terminates the lifecycle with TokenTransportError.
    {
      const { socket, pending } = freshPeer();
      socket.deliver(bindingSeed());
      const lifecycle = await pending;
      let terminalErr: Error | undefined;
      lifecycle.onTerminal((e) => {
        terminalErr = e;
      });
      socket.deliver(malformedPush);
      withDiagnostics('control-malformed-push', malformedPush, undefined, undefined, () => {
        expect(terminalErr).toBeInstanceOf(TokenTransportError);
        assertTokenTyped('control-malformed-push', malformedPush, terminalErr);
      });
      await lifecycle.close().catch(() => undefined);
    }
    for (const m of mutants) {
      const { socket, pending } = freshPeer();
      socket.deliver(bindingSeed());
      const lifecycle = await pending;
      const seen: unknown[] = [];
      let terminalErr: Error | undefined;
      lifecycle.onTerminal((e) => {
        terminalErr = e;
      });
      lifecycle.registerSubscription(0, { terminate() {} }, (push) => seen.push(push));
      socket.deliver(m.bytes);
      withDiagnostics(m.name, m.bytes, m.offset, m.byte, () => {
        if (terminalErr !== undefined) {
          // (c) Typed terminal: malformed push must not reach any handler.
          terminal++;
          expect(seen).toHaveLength(0);
          expect(terminalErr).toBeInstanceOf(TokenTransportError);
          assertTokenTyped(m.name, m.bytes, terminalErr, m.offset, m.byte);
        } else if (seen.length > 0) {
          // (a) handler-called: a typed push shape reached the sub0 handler;
          // compared to the seed the value differs EXPLICITLY (a mutant is
          // never byte-identical input, so an equal decode is a failure).
          handlerCalled++;
          const push = seen[0] as { push: string; sub: number; seq: number };
          expect(['event', 'ready', 'gap', 'slow_consumer', 'closed']).toContain(push.push);
          expect(push.sub).toBe(0);
          expect(JSON.stringify(push)).not.toEqual(JSON.stringify(seedDecoded));
        } else {
          // (b) No handler call and no terminal: the frame was buffered
          // (valid push for a handler-less sub) or ignored (no recognized
          // push/rid). Distinguish via the decoded structure: a valid push
          // for another sub is replayed by a LATE registration; anything
          // else proves live by the seed push reaching the sub0 handler.
          let push: { readonly sub: number | bigint } | undefined;
          let decErr: unknown;
          try {
            const frame = decodeSessionEnvelope(m.bytes);
            if (frame.role === ROLE_PUSH) push = { sub: frame.push.sub };
          } catch (e) {
            decErr = e;
          }
          if (push !== undefined && push.sub !== 0) {
            // Buffered: the late subscription replays the buffered push.
            const late: unknown[] = [];
            lifecycle.registerSubscription(push.sub, { terminate() {} }, (p) => late.push(p));
            expect(late).toHaveLength(1);
            bufferedOrIgnored++;
          } else if (push !== undefined || decErr !== undefined) {
            failCase(m.name, m.bytes, `valid push for registered sub0 was not delivered and did not terminate (decErr=${String(decErr)})`, m.offset, m.byte);
          } else {
            // Ignored: prove the lifecycle remains live — the valid producer
            // seed push still reaches the registered sub0 handler.
            socket.deliver(seed);
            expect(seen).toHaveLength(1);
            bufferedOrIgnored++;
          }
        }
      });
      // Every case is a fresh lifecycle; async close is always awaited.
      await lifecycle.close().catch(() => undefined);
    }
    expect(handlerCalled + bufferedOrIgnored + terminal).toBe(mutants.length);
    // Each outcome has ≥1 actual control among the unmutated producer frames
    // above (handler-called seed, late-subscription buffer, ignored+live
    // probe, malformed terminal), all asserted locally in their blocks.
  });
});
