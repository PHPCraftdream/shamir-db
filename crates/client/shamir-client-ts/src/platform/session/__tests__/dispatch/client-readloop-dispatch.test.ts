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
import { ShamirDbError, ShamirTimeoutError } from '../../../../core/support/errors.js';
import { encodeDbResponse } from '../../../../core/support/wire-dict/root/response.js';
import { decodeDbReply } from '../../../../core/support/wire-dict/adapters/impl/c4d/bridge/db-bridge.js';
import { decodeResponseEnvelope } from '../../../../core/support/wire-dict/adapters/impl/c4d/session-envelope.js';
import {
  numericErrorEnvelope,
  numericResponseEnvelope,
} from '../../../../core/support/wire-dict/__tests__/numeric-envelope.js';
import type { ResumeOptions } from '../../../../core/types/connection.js';
import {
  assertTyped,
  byteMutants,
  countMutants,
  assertCountCorpus,
  failCase,
  isLibraryRefusal,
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
  /** Times `close()` was called (by the client OR the test). */
  closeCount = 0;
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
    this.closeCount++;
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
  return numericResponseEnvelope(1, encodeDbResponse({ kind: 'pong' }));
}

/**
 * Producer fallback reply for the SAME pending `rid: 1`, deliberately
 * distinguishable from the seed's nested res via the fallback-only `via`
 * field. Both replies come from the framing producer — no hand-typed wire
 * bytes — so a routed seed and an unrouted fallback are never confusable.
 */
function fallbackReply(): Uint8Array {
  return numericResponseEnvelope(1, encodeDbResponse({ kind: 'error', code: 'fallback', message: 'fallback' }));
}

/** Deep value equality without throwing (for oracle control flow). */
function sameValue(a: unknown, b: unknown): boolean {
  try {
    expect(a).toEqual(b);
    return true;
  } catch {
    return false;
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
  const rec = value as Record<string, unknown>;
  if (!('kind' in rec)) {
    failCase(label, bytes, 'caller response lacks a `kind` field', offset, byte);
  }
  return rec;
}

/**
 * The caller-level oracle with TWO DISTINCT producer-made replies: the clean
 * seed (`rid=1,res=pong`) and a distinguishable valid fallback
 * (`rid=1,res={kind:'pong',via:'fallback'}`). During byte mutations the
 * mutated frame is delivered and then the fallback: a returned value equal
 * to the mutant's own nested `res` (and differing from BOTH the fallback and
 * the seed) means the mutant frame was ROUTED; the fallback value means the
 * frame was UNROUTED; ANY equality with the seed reply is a FAILURE — a
 * malformed outer envelope must never be silently hidden behind the seed.
 * A rejected request is a refusal ONLY when it is a typed non-timeout Error;
 * `ShamirTimeoutError` ALWAYS fails the case — the caller's own budget must
 * never stand in for a peer refusal.
 */
function classifyOutcome(
  label: string,
  bytes: Uint8Array,
  o: Outcome,
  seedValue: Record<string, unknown>,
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
    if (mutValue !== undefined && sameValue(rec, mutValue)) {
      // Routed: equals the mutant's nested `res` only when it differs from
      // BOTH the fallback and the seed reply.
      if (sameValue(rec, fallbackValue)) {
        failCase(label, bytes, 'routed value equals the fallback reply', offset, byte);
      }
      if (sameValue(rec, seedValue)) {
        failCase(label, bytes, 'mutant frame silently resolved as the seed reply', offset, byte);
      }
      return { kind: 'accepted', value: rec };
    }
    if (sameValue(rec, seedValue)) {
      // Any resolved equality with the seed reply is a failure: a mutated
      // or random outer envelope must never come back as the clean seed.
      failCase(label, bytes, 'caller value equals the seed reply (silent pass-through)', offset, byte);
    }
    if (sameValue(rec, fallbackValue)) {
      return { kind: 'unrouted', value: rec };
    }
    failCase(label, bytes, 'caller value matches neither mutant res, fallback, nor (forbidden) seed', offset, byte);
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
  return decodeResponseEnvelope(bytes).res;
}

/**
 * Decoded-structure predicate: the decoded nested `res` of an envelope is a
 * record whose `kind` is NOT a string. Exactly these byte mutants form the
 * excluded set of the ordinary matrix (and the no-kind oracle below).
 */
function decodedResLacksStringKind(bytes: Uint8Array): boolean {
  try {
    const res = decodeDbReply(nestedRes(bytes));
    if (res === null || typeof res !== 'object' || Array.isArray(res)) {
      return false;
    }
    return typeof (res as Record<string, unknown>).kind !== 'string';
  } catch {
    return false;
  }
}

describe('client readLoop dispatch under hostile peer frames', () => {
  const seed = responseSeed();

  it('control: fresh fake peer routes the seed reply, not the fallback', async () => {
    const { client, socket } = await clientWithValidPeer();
    const seedRes = assertCallerRecord('seed', seed, decodeDbReply(nestedRes(seed)));
    const fallbackRes = assertCallerRecord('fallback', fallbackReply(), decodeDbReply(nestedRes(fallbackReply())));
    expect(sameValue(seedRes, fallbackRes)).toBe(false);
    const pending = client.ping();
    socket.pushFrame(seed);
    // Caller-level oracle: the caller sees the DECODED NESTED `res`, never
    // the whole `{rid, res}` envelope — and it is the SEED that routed: the
    // exact pong value, with no fallback-only field, and the fallback frame
    // was never even delivered.
    await expect(pending).resolves.toEqual(seedRes);
    const routed = (await pending) as Record<string, unknown>;
    expect('via' in routed).toBe(false);
    await client.close();
  });

  it('every single-byte replacement of the response frame ends typed for the caller', async () => {
    const seedBytes = responseSeed();
    const seedRes = assertCallerRecord('seed', seedBytes, decodeDbReply(nestedRes(seedBytes)));
    const fallbackBytes = fallbackReply();
    const fallbackRes = assertCallerRecord('fallback', fallbackBytes, decodeDbReply(nestedRes(fallbackBytes)));
    expect(sameValue(seedRes, fallbackRes)).toBe(false);
    const mutants = byteMutants(seedBytes);
    // Ordinary matrix excludes EXACTLY the byte mutants whose decoded nested
    // response lacks a string `kind` (decoded values, not offsets) — those
    // are the no-kind oracle below. No other mutated envelope is skipped.
    const noKindMutants = mutants.filter((m) => decodedResLacksStringKind(m.bytes));
    const excluded = noKindMutants.length;
    const noKindNames = new Set(noKindMutants.map((m) => m.name));
    let cases = 0;
    let categorized = 0;
    let routed = 0;
    let unrouted = 0;
    let refused = 0;
    for (const m of mutants) {
      if (noKindNames.has(m.name)) continue;
      const { client, socket } = await clientWithValidPeer();
      const pending = outcome(() => client.ping(), m.name, 2000, m.bytes, m.offset, m.byte);
      // Mutated frame FIRST, then the distinguishable fallback reply: a
      // one-byte mutation may legitimately change `rid` and leave the
      // request unrouted (client.ts:345-346 silently drops it). The caller
      // then settles on THIS fallback instead of waiting out its budget —
      // a caller timeout is never an allowed pass, and an equality with the
      // seed reply is a hard failure inside classifyOutcome.
      socket.pushFrame(m.bytes);
      socket.pushFrame(fallbackBytes);
      const o = await pending;
      let mutValue: unknown;
      try {
        mutValue = decodeDbReply(nestedRes(m.bytes));
      } catch {
        mutValue = undefined;
      }
      const c = classifyOutcome(m.name, m.bytes, o, seedRes, fallbackRes, mutValue, m.offset, m.byte);
      withDiagnostics(m.name, m.bytes, m.offset, m.byte, () => {
        if (c.kind === 'refused') {
          refused++;
        } else if (c.kind === 'accepted') {
          // Routed: value equals the mutant's decoded nested `res`, differs
          // from BOTH the fallback and the seed reply, and survives a stable
          // codec round-trip.
          routed++;
        } else {
          // Unrouted mutant: the caller got the distinct fallback reply, not
          // a partial mutant, not the seed, and not a timeout.
          unrouted++;
        }
      });
      await client.close();
      categorized++;
      cases++;
    }
    // Exclusion-count assertion with a recomputed message: excluded no-kind
    // cases plus categorized cases must recount the full corpus exactly.
    expect(
      `excluded=${excluded} categorized=${categorized} corpus=${mutants.length}`,
    ).toBe(
      `excluded=${noKindMutants.length} categorized=${mutants.length - noKindMutants.length} corpus=${mutants.length}`,
    );
    expect(excluded).toBeGreaterThan(0);
    expect(routed + unrouted + refused).toBe(categorized);
    expect(routed).toBeGreaterThan(0);
    expect(cases).toBe(categorized);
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
    const seedRes = assertCallerRecord('seed', seedBytes, decodeDbReply(nestedRes(seedBytes)));
    const fallbackBytes = fallbackReply();
    const fallbackRes = assertCallerRecord('fallback', fallbackBytes, decodeDbReply(nestedRes(fallbackBytes)));
    expect(sameValue(seedRes, fallbackRes)).toBe(false);
    const mutants = countMutants(seedBytes);
    assertCountCorpus(seedBytes, mutants, 3);
    let cases = 0;
    let unrouted = 0;
    let refused = 0;
    for (const m of mutants) {
      const { client, socket } = await clientWithValidPeer();
      const pending = outcome(() => client.ping(), m.name, 2000, m.bytes, m.offset, m.byte);
      // Mutated outer envelope FIRST, then the distinct fallback: a
      // widened/garbage count may change the decoded `rid` and leave the
      // request unrouted; the caller then settles on the fallback — never
      // on a caller timeout, and NEVER on the seed reply (a mutated outer
      // envelope resolving to the seed value is a hard failure below).
      socket.pushFrame(m.bytes);
      socket.pushFrame(fallbackBytes);
      const o = await pending;
      let mutValue: unknown;
      try {
        mutValue = decodeDbReply(nestedRes(m.bytes));
      } catch {
        mutValue = undefined;
      }
      const c = classifyOutcome(m.name, m.bytes, o, seedRes, fallbackRes, mutValue, m.offset, m.byte);
      withDiagnostics(m.name, m.bytes, m.offset, m.byte, () => {
        // A widened/garbage count must break the envelope decode (typed
        // refusal) or resolve EXACTLY the fallback (legitimate unrouted).
        // Routing a count mutant as a VALID response would be a protocol
        // hole, and a seed-value resolution would be a silent pass-through.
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
    const seedRes = assertCallerRecord('seed', seedBytes, decodeDbReply(nestedRes(seedBytes)));
    const fallbackBytes = fallbackReply();
    const fallbackRes = assertCallerRecord('fallback', fallbackBytes, decodeDbReply(nestedRes(fallbackBytes)));
    expect(sameValue(seedRes, fallbackRes)).toBe(false);
    const mutants = randomMutants(seedBytes, 64, 0x7b3aa5);
    let cases = 0;
    let refused = 0;
    for (const m of mutants) {
      const { client, socket } = await clientWithValidPeer();
      const pending = outcome(() => client.ping(), m.name, 2000, m.bytes);
      // Random bytes, then the distinct fallback: the caller must settle on
      // EXACTLY the fallback value (unrouted) or a typed refusal — anything
      // else (seed equality included) is a failure inside classifyOutcome.
      socket.pushFrame(m.bytes);
      socket.pushFrame(fallbackBytes);
      const o = await pending;
      const c = classifyOutcome(m.name, m.bytes, o, seedRes, fallbackRes, undefined);
      withDiagnostics(m.name, m.bytes, m.offset, undefined, () => {
        if (c.kind === 'refused') {
          refused++;
        } else if (c.kind === 'unrouted') {
          // Exactly the fallback: already enforced by classifyOutcome.
        } else {
          failCase(m.name, m.bytes, 'random frame routed as a valid response', m.offset);
        }
      });
      await client.close();
      cases++;
    }
    expect(cases).toBe(mutants.length);
    expect(refused).toBeGreaterThan(0);
  });

  it('fatal rid-less error frame rejects pending typed and stops the loop', async () => {
    const { client, socket } = await clientWithValidPeer();
    const pending = outcome(() => client.ping(), 'fatal-error-frame');
    socket.pushFrame(numericErrorEnvelope(undefined, 'peer went away'));
    const o = await pending;
    expect(o.kind).toBe('rejected');
    assertTyped('fatal-error-frame', responseSeed(), (o as { error: unknown }).error);
    await client.close();
  });

  /**
   * A frame whose body is msgpack nil must settle the pending request as a
   * typed rejection (not RangeError/TypeError, not a raw library decode
   * throw) and stop the read loop cleanly — never a hang via an unhandled
   * rejection outside the parse try/catch.
   */
  async function null_frame_rejects_pending_typed_and_stops_the_loop(): Promise<void> {
    const { client, socket } = await clientWithValidPeer(60_000);
    const frame = encode(null);
    const pending = client.ping();
    // Own 2s race that RESOLVES to the 'hang' marker instead of throwing,
    // so the oracle assertion below (not the harness) is the failure.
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
    // Typed-outcome oracle: the request must settle as a REJECTION, and the
    // error must be a module-typed Error that is NOT a RangeError/TypeError.
    // 'hang' fails the contract, and so does a bare 'resolved'.
    if (settled === 'hang') {
      failCase('null_frame', frame, 'hang: pending request never settled', 0);
    }
    if (settled.kind !== 'rejected') {
      failCase('null_frame', frame, `expected typed rejection, got ${settled.kind}`, 0);
    }
    // Strict module-typed oracle: a library refusal (DecodeError / DataView
    // RangeError from @msgpack/msgpack) must NOT count as passing — the
    // loop must reject with its own typed Error, not a raw decode throw.
    if (isLibraryRefusal(settled.error)) {
      failCase('null_frame', frame, `library refusal is not a typed module outcome: ${String(settled.error)}`, 0);
    }
    assertTyped('null_frame', frame, settled.error, 0);
  }

  /**
   * Regression: after a nil outer frame the client must be TERMINAL, not
   * merely quiet. A NEW request issued BEFORE closing (requestTimeoutMs=0, so
   * no per-request timeout exists) must reject IMMEDIATELY with the SAME
   * typed ShamirDbError the first request saw — never a hang, never a
   * timeout, never a fresh unrelated error.
   */
  it('nil outer frame is terminal: a new request rejects immediately with the same typed error', async () => {
    const { client, socket } = await clientWithValidPeer(0);
    const frame = encode(null);
    const first = client.ping();
    socket.pushFrame(frame);
    const firstErr: unknown = await first.then(
      () => { throw new Error('FAIL first request resolved after a nil outer frame'); },
      (error: unknown) => error,
    );
    assertTyped('terminal_first', frame, firstErr, 0);
    expect(firstErr).toBeInstanceOf(ShamirDbError);
    // Terminal oracle: the fatal refusal must ALREADY have closed the
    // underlying socket exactly once (the read loop's own fatal close),
    // before any explicit client close below.
    expect(socket.closeCount).toBe(1);
    // NEW request on the now-terminal client, timeouts DISABLED.
    const second = client.ping();
    const secondSettled = await Promise.race([
      second.then(
        () => ({ kind: 'resolved' }) as { kind: 'resolved' },
        (error: unknown) => ({ kind: 'rejected', error }) as { kind: 'rejected'; error: unknown },
      ),
      new Promise<'hang'>((resolve) => {
        const t = setTimeout(() => resolve('hang'), 500);
        (t as { unref?: () => void }).unref?.();
      }),
    ]);
    if (secondSettled === 'hang') {
      failCase('terminal_second', frame, 'hang: a NEW request after a fatal frame must reject immediately', 0);
    }
    if (secondSettled.kind !== 'rejected') {
      failCase('terminal_second', frame, `second request ${secondSettled.kind} on a terminal client`, 0);
    }
    // SAME terminal error object, typed ShamirDbError, never a timeout.
    expect(secondSettled.error).toBe(firstErr);
    expect(secondSettled.error).toBeInstanceOf(ShamirDbError);
    expect(secondSettled.error).not.toBeInstanceOf(ShamirTimeoutError);
    await client.close();
  });

  it('null frame rejects pending typed and stops the loop', async () => {
    await null_frame_rejects_pending_typed_and_stops_the_loop();
  });

  /**
   * A binary outer frame (msgpack `bin` decodes to a Uint8Array — an
   * ArrayBuffer view) is as non-map a fatal protocol violation as null: the
   * pending request must reject typed (ShamirDbError, never a library decode
   * refusal, never a hang or an unrouted drop).
   */
  it('binary outer frame rejects pending typed', async () => {
    const { client, socket } = await clientWithValidPeer(60_000);
    const frame = encode(new Uint8Array([1, 2, 3, 4]));
    const pending = outcome(() => client.ping(), 'binary_outer_frame', 2000, frame);
    socket.pushFrame(frame);
    const o = await pending;
    if (o.kind !== 'rejected') {
      failCase('binary_outer_frame', frame, `expected typed rejection, got ${o.kind}`, 0);
    }
    const err = (o as { error: unknown }).error;
    if (isLibraryRefusal(err)) {
      failCase('binary_outer_frame', frame, `library refusal is not a typed module outcome: ${String(err)}`, 0);
    }
    assertTyped('binary_outer_frame', frame, err, 0);
    expect(err).toBeInstanceOf(ShamirDbError);
    // Fatal-refusal close oracle: the read loop's fatal refusal closes the
    // underlying socket exactly once, BEFORE the explicit client close.
    expect(socket.closeCount).toBe(1);
    await client.close();
  });

  /**
   * A nested response whose `kind` is absent or not a string must REJECT the
   * pending ping with a typed Error; a resolved caller value is the failure.
   * The mutant is found by decoded structure over the producer corpus (never
   * a hardcoded byte offset), and the pending promise is raced against a
   * bounded local timer so it is always handled.
   */
  async function response_without_kind_rejects_typed(): Promise<void> {
    const seedBytes = responseSeed();
    const mutant = byteMutants(seedBytes).find((m) => decodedResLacksStringKind(m.bytes));
    if (mutant === undefined) {
      failCase('no_kind', seedBytes, 'no producer byte mutant yields a nested response without a string `kind`');
    }
    const { client, socket } = await clientWithValidPeer(60_000);
    const pending = client.ping();
    // Bounded local race that RESOLVES to the 'hang' marker instead of
    // throwing, so the oracle below (not the harness) is the failure;
    // both race branches keep the pending promise handled.
    const timer = new Promise<'hang'>((resolve) => {
      const t = setTimeout(() => resolve('hang'), 2000);
      (t as { unref?: () => void }).unref?.();
    });
    socket.pushFrame(mutant.bytes);
    const settled = await Promise.race([
      pending.then(
        () => ({ kind: 'resolved' }) as { kind: 'resolved' },
        (error: unknown) => ({ kind: 'rejected', error }) as { kind: 'rejected'; error: unknown },
      ),
      timer,
    ]);
    await client.close();
    // Strict oracle: hang fails, a resolved caller value IS the defect, and
    // the rejection must be a typed Error (never RangeError/TypeError, never
    // a raw library refusal standing in for a module outcome).
    if (settled === 'hang') {
      failCase('no_kind', mutant.bytes, 'hang: pending request never settled', mutant.offset, mutant.byte);
    }
    if (settled.kind !== 'rejected') {
      failCase(
        'no_kind',
        mutant.bytes,
        `nested response without a string \`kind\` was delivered to the caller (${settled.kind})`,
        mutant.offset,
        mutant.byte,
      );
    }
    if (isLibraryRefusal(settled.error)) {
      failCase('no_kind', mutant.bytes, `library refusal is not a typed module outcome: ${String(settled.error)}`, mutant.offset, mutant.byte);
    }
    assertTyped('no_kind', mutant.bytes, settled.error, mutant.offset, mutant.byte);
  }

  it('response without a string kind rejects typed, never delivered to the caller', async () => {
    await response_without_kind_rejects_typed();
  });
});
