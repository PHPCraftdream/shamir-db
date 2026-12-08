/**
 * Hostile-input tests for the client's response dispatch: the readLoop in
 * `core/client/client.ts` is the point where a real ShamirClient takes a
 * peer frame. The client is obtained through the real integration entry
 * point `ShamirClient.resume` over a fake WS peer. Seeds come only from
 * `framing.encode` (request envelope shape `{rid, res}`). Oracles: a
 * damaged frame yields a typed outcome for every pending request, never a
 * hang, never a partial message; a fresh valid peer still succeeds.
 */

import { describe, expect, it, afterEach } from 'vitest';
import type { Socket, Platform } from '../../../../core/support/platform.js';
import { encode, decode } from '../../../../core/protocol/framing.js';
import { ShamirClient } from '../../../../core/client/client.js';
import { ShamirTimeoutError } from '../../../../core/support/errors.js';
import type { ResumeOptions } from '../../../../core/types/connection.js';
import {
  assertTyped,
  byteMutants,
  countMutants,
  failCase,
  outcome,
  prefixMutants,
  randomMutants,
  withDiagnostics,
  type Outcome,
} from './harness.js';

const openedClients: ShamirClient[] = [];
afterEach(async () => {
  while (openedClients.length > 0) {
    const c = openedClients.pop()!;
    try {
      await c.close();
    } catch {
      /* already closed */
    }
  }
});

class FakeSocket implements Socket {
  sent: Uint8Array[] = [];
  private messageHandler: (data: Uint8Array) => void = () => {};
  private closeHandler: (err?: Error) => void = () => {};
  private pending: Uint8Array[] = [];
  private registered = false;
  private closed = false;
  send(data: Uint8Array): void {
    if (this.closed) throw new Error('connection closed');
    this.sent.push(data);
  }
  onMessage(h: (data: Uint8Array) => void): void {
    this.messageHandler = h;
    this.registered = true;
    const queued = this.pending;
    this.pending = [];
    for (const f of queued) this.messageHandler(f);
  }
  onClose(h: (err?: Error) => void): void {
    this.closeHandler = h;
  }
  close(): Promise<void> {
    this.closed = true;
    this.closeHandler();
    return Promise.resolve();
  }
  pushFrame(body: Uint8Array): void {
    const len = body.length >>> 0;
    const buf = new Uint8Array(4 + body.length);
    buf[0] = (len >>> 24) & 0xff;
    buf[1] = (len >>> 16) & 0xff;
    buf[2] = (len >>> 8) & 0xff;
    buf[3] = len & 0xff;
    buf.set(body, 4);
    if (this.registered) this.messageHandler(buf);
    else this.pending.push(buf);
  }
}

function platformWithSocket(): { platform: Platform; socket: FakeSocket } {
  const socket = new FakeSocket();
  const platform: Platform = {
    hmacSha256: () => new Uint8Array(32),
    sha256: () => new Uint8Array(32),
    randomBytes: (n) => {
      const out = new Uint8Array(n);
      for (let i = 0; i < n; i++) out[i] = (i * 31 + 7) & 0xff;
      return out;
    },
    timingSafeEqual: (a, b) => a.length === b.length,
    argon2id: async () => new Uint8Array(32),
    openSocket: async () => socket,
  };
  return { platform, socket };
}

function resumeOpts(requestTimeoutMs = 10): ResumeOptions {
  return {
    host: '127.0.0.1',
    port: 9999,
    ticket: new Uint8Array([1, 2, 3, 4]),
    serverPubKey: new Uint8Array(32).fill(0xab),
    requestTimeoutMs,
  };
}

async function clientWithValidPeer(
  requestTimeoutMs = 250,
): Promise<{ client: ShamirClient; socket: FakeSocket }> {
  const { platform, socket } = platformWithSocket();
  socket.pushFrame(
    encode([
      new Uint8Array(32).fill(0x01),
      BigInt('1830000000000000000'),
      new Uint8Array([10, 20, 30, 40]),
      BigInt('9999999999999999999'),
      2,
    ]),
  );
  const client = await ShamirClient.resume(platform, resumeOpts(requestTimeoutMs));
  openedClients.push(client);
  return { client, socket };
}

/** Producer seed: the response envelope shape the client dispatches on. */
function responseSeed(): Uint8Array {
  return encode({ rid: 1, res: encode({ kind: 'pong' }) });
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
  const rec = value as Record<string, unknown>;
  if (!('kind' in rec)) {
    failCase(label, bytes, 'caller response lacks a `kind` field', offset, byte);
  }
  return rec;
}

/**
 * The caller-level oracle. A rejected request is a refusal ONLY when it is a
 * typed non-timeout Error; `ShamirTimeoutError` ALWAYS fails the case — the
 * caller's own budget must never stand in for a peer refusal. Unrouted
 * mutants (e.g. one-byte/count mutations that legitimately change `rid`,
 * which client.ts:345-346 silently drops) are covered by delivering a known
 * valid producer-created fallback reply for the same pending request, so the
 * caller settles on either the mutant's own nested `res` (routed) or the
 * clean fallback (unrouted) — never on a timeout.
 */
function classifyOutcome(
  label: string,
  bytes: Uint8Array,
  o: Outcome,
  fallbackValue: Record<string, unknown>,
  mutValue: unknown,
  offset?: number,
  byte?: number,
):
  | { kind: 'accepted'; value: Record<string, unknown> }
  | { kind: 'unrouted'; value: Record<string, unknown> }
  | { kind: 'refused' } {
  if (o.kind === 'resolved') {
    const rec = assertCallerRecord(label, bytes, o.value, offset, byte);
    // Stable nested result: survives a round-trip through the framing codec.
    expect(decode(encode({ ...rec }))).toEqual(rec);
    if (mutValue !== undefined) {
      try {
        expect(rec).toEqual(mutValue);
        // Routed: the caller value equals the decoded nested `res` of the
        // mutated envelope and differs from the seed/fallback reply.
        expect(rec).not.toEqual(fallbackValue);
        return { kind: 'accepted', value: rec };
      } catch {
        /* not the mutant's own value — fall through to the fallback check */
      }
    }
    try {
      expect(rec).toEqual(fallbackValue);
      return { kind: 'unrouted', value: rec };
    } catch {
      /* fall through to the mismatch failure */
    }
    failCase(label, bytes, 'caller value matches neither mutant res nor fallback reply', offset, byte);
  }
  if (o.kind === 'hang') failCase(label, bytes, 'hang', offset, byte);
  if (o.error instanceof ShamirTimeoutError) {
    failCase(label, bytes, 'caller timeout: budget must never stand in for a refusal', offset, byte);
  }
  assertTyped(label, bytes, o.error, offset, byte);
  return { kind: 'refused' };
}

/** The decoded nested `res` bytes of an envelope-shaped frame. */
function nestedRes(bytes: Uint8Array): Uint8Array {
  const env = decode(bytes);
  if (env === null || typeof env !== 'object' || Array.isArray(env)) {
    throw new Error(`expected envelope map, got ${String(env)}`);
  }
  const res = (env as Record<string, unknown>).res;
  if (!(res instanceof Uint8Array)) throw new Error(`expected res bytes, got ${String(res)}`);
  return res;
}

describe('client readLoop dispatch under hostile peer frames', () => {
  const seed = responseSeed();

  it('control: fresh fake peer, valid response resolves ping to the decoded nested res', async () => {
    const { client, socket } = await clientWithValidPeer();
    const pending = client.ping();
    socket.pushFrame(seed);
    // Caller-level oracle: the caller sees the DECODED NESTED `res`, never
    // the whole `{rid, res}` envelope.
    await expect(pending).resolves.toEqual(decode(nestedRes(seed)));
    await client.close();
  });

  it('every single-byte replacement of the response frame ends typed for the caller', async () => {
    const seedBytes = responseSeed();
    const seedRes = assertCallerRecord('seed', seedBytes, decode(nestedRes(seedBytes)));
    const mutants = byteMutants(seedBytes);
    let cases = 0;
    let routed = 0;
    let unrouted = 0;
    let refused = 0;
    for (const m of mutants) {
      const { client, socket } = await clientWithValidPeer();
      const pending = outcome(() => client.ping(), m.name, 2000, m.bytes, m.offset, m.byte);
      socket.pushFrame(m.bytes);
      // Known valid producer-created reply for the SAME pending request:
      // a one-byte mutation may legitimately change `rid` and leave the
      // request unrouted (client.ts:345-346 silently drops it). The caller
      // then settles on THIS fallback instead of waiting out its budget —
      // a caller timeout is never an allowed pass.
      socket.pushFrame(seedBytes);
      const o = await pending;
      let mutValue: unknown;
      try {
        mutValue = decode(nestedRes(m.bytes));
      } catch {
        mutValue = undefined;
      }
      const c = classifyOutcome(m.name, m.bytes, o, seedRes, mutValue, m.offset, m.byte);
      withDiagnostics(m.name, m.bytes, m.offset, m.byte, () => {
        if (c.kind === 'refused') {
          refused++;
        } else if (c.kind === 'accepted') {
          // Caller-level oracle already enforced inside classifyOutcome:
          // value equals the mutant's decoded nested `res`, differs from the
          // seed reply, and survives a stable codec round-trip.
          routed++;
        } else {
          // Unrouted mutant: the caller got the clean fallback reply, not a
          // partial mutant and not a timeout.
          unrouted++;
        }
      });
      await client.close();
      cases++;
    }
    expect(routed + unrouted + refused).toBe(mutants.length);
    expect(routed).toBeGreaterThan(0);
    expect(cases).toBe(mutants.length);
  });

  it('empty and proper prefixes end typed (framer close, no partial delivery, no caller timeout)', async () => {
    const seedBytes = responseSeed();
    const mutants = prefixMutants(seedBytes);
    let cases = 0;
    let refused = 0;
    for (const m of mutants) {
      const { client, socket } = await clientWithValidPeer();
      const pending = outcome(() => client.ping(), m.name, 2000, m.bytes);
      socket.pushFrame(m.bytes);
      const o = await pending;
      withDiagnostics(m.name, m.bytes, m.offset, undefined, () => {
        if (o.kind === 'rejected') {
          // A truncated frame kills the framer: every pending request must
          // reject typed — a caller timeout here would be a masquerade.
          if (o.error instanceof ShamirTimeoutError) {
            failCase(m.name, m.bytes, 'caller timeout masquerading as refusal', m.offset);
          }
          assertTyped(m.name, m.bytes, o.error, m.offset);
          refused++;
        } else {
          throw new Error(`HANG ${m.name}: unexpected ${o.kind}`);
        }
      });
      await client.close();
      cases++;
    }
    expect(refused).toBe(mutants.length);
    expect(cases).toBe(mutants.length);
  });

  it('msgpack header count rewrites of the response envelope end typed', async () => {
    const seedBytes = responseSeed();
    const seedRes = assertCallerRecord('seed', seedBytes, decode(nestedRes(seedBytes)));
    const mutants = countMutants(seedBytes);
    let cases = 0;
    let unrouted = 0;
    let refused = 0;
    for (const m of mutants) {
      const { client, socket } = await clientWithValidPeer();
      const pending = outcome(() => client.ping(), m.name, 2000, m.bytes, m.offset, m.byte);
      socket.pushFrame(m.bytes);
      // Same fallback rule as byte mutants: a widened/garbage count may
      // change the decoded `rid` and leave the request unrouted; the caller
      // then settles on the clean fallback — never on a caller timeout.
      socket.pushFrame(seedBytes);
      const o = await pending;
      let mutValue: unknown;
      try {
        mutValue = decode(nestedRes(m.bytes));
      } catch {
        mutValue = undefined;
      }
      const c = classifyOutcome(m.name, m.bytes, o, seedRes, mutValue, m.offset, m.byte);
      withDiagnostics(m.name, m.bytes, m.offset, m.byte, () => {
        // A widened/garbage count must break the envelope decode (typed
        // refusal) or leave the frame unrouted (clean fallback). Routing a
        // count mutant as a VALID response would be a protocol hole.
        if (c.kind === 'refused') {
          refused++;
        } else if (c.kind === 'unrouted') {
          unrouted++;
        } else {
          failCase(m.name, m.bytes, 'count mutant routed as a valid response', m.offset, m.byte);
        }
      });
      await client.close();
      cases++;
    }
    expect(refused + unrouted).toBe(mutants.length);
    expect(cases).toBe(mutants.length);
  });

  it('64 pseudo-random byte strings end typed for the caller', async () => {
    const seedBytes = responseSeed();
    const seedRes = assertCallerRecord('seed', seedBytes, decode(nestedRes(seedBytes)));
    const mutants = randomMutants(seedBytes, 64, 0x7b3aa5);
    let cases = 0;
    let refused = 0;
    for (const m of mutants) {
      const { client, socket } = await clientWithValidPeer();
      const pending = outcome(() => client.ping(), m.name, 2000, m.bytes);
      socket.pushFrame(m.bytes);
      // Fallback rule: if the random frame happens to decode with a changed
      // `rid`, the caller settles on the clean fallback, never on a timeout.
      socket.pushFrame(seedBytes);
      const o = await pending;
      const c = classifyOutcome(m.name, m.bytes, o, seedRes, undefined);
      if (c.kind === 'refused') refused++;
      await client.close();
      cases++;
    }
    expect(cases).toBe(mutants.length);
    expect(refused).toBeGreaterThan(0);
  });

  it('fatal rid-less error frame rejects pending typed and stops the loop', async () => {
    const { client, socket } = await clientWithValidPeer();
    const pending = outcome(() => client.ping(), 'fatal-error-frame');
    socket.pushFrame(encode({ error: 'peer went away' }));
    const o = await pending;
    expect(o.kind).toBe('rejected');
    assertTyped('fatal-error-frame', responseSeed(), (o as { error: unknown }).error);
    await client.close();
  });

  /**
   * RED ORACLE (suspected production defect, kept red on purpose)
   * client.ts:277-286 casts decode(frameBytes) to Record unchecked: a frame
   * whose body is msgpack nil makes `frame.rid` throw a TypeError OUTSIDE
   * the parse try/catch. `void this.readLoop()` then becomes an unhandled
   * rejection, the loop is dead, and the pending request is never settled:
   * hang, not a typed outcome.
   */
  async function red_null_frame_hangs_read_loop(): Promise<void> {
    const { client, socket } = await clientWithValidPeer(60_000);
    const frame = encode(null);
    const pending = client.ping();
    // Own 2s race that RESOLVES to the 'hang' marker instead of throwing,
    // so the oracle assertion below (not the harness) is the red failure.
    // The ping rejection handler keeps the pending promise handled.
    const timer = new Promise<'hang'>((resolve) => {
      const t = setTimeout(() => resolve('hang'), 2000);
      (t as { unref?: () => void }).unref?.();
    });
    socket.pushFrame(frame);
    const settled = await Promise.race([
      pending.then(
        () => ({ kind: 'resolved' }) as { kind: 'resolved' },
        (error: unknown) => ({ kind: 'rejected', error }) as { kind: 'rejected'; error: unknown },
      ),
      timer,
    ]);
    await client.close();
    // Typed-outcome oracle: the request must NOT hang. This fails today.
    expect(settled).not.toBe('hang');
    if (settled !== 'hang' && settled.kind === 'rejected') {
      assertTyped('red_null_frame', frame, settled.error, 0);
    }
  }

  it('red_null_frame_hangs_read_loop (kept red on purpose)', async () => {
    await red_null_frame_hangs_read_loop();
  });
});
