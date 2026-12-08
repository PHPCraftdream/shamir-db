/**
 * Hostile-input tests for the session-establishment dispatch: the client
 * really takes the peer resume_ok frame in
 * `core/protocol/session/resume.ts` (`resumeOverLink`) via
 * `ShamirClient.resume`. Seeds come only from `framing.encode` of the
 * positional ResumeOkWire array, delivered through the fake WS peer.
 * Oracles: rejection is typed, no session identity is installed on failure
 * (resume never resolves a client), fresh valid peer succeeds.
 */

import { describe, expect, it } from 'vitest';
import type { Socket, Platform } from '../../../../core/support/platform.js';
import { encode, decode } from '../../../../core/protocol/framing.js';
import { ShamirClient } from '../../../../core/client/client.js';
import type { ResumeOptions } from '../../../../core/types/connection.js';
import {
  assertCountCorpus,
  assertTyped,
  byteMutants,
  countMutants,
  outcome,
  prefixMutants,
  randomMutants,
  withDiagnostics,
} from './harness.js';

// Fake peer socket: frames pushed before the framer registers are buffered.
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
  /** Producer form of `WsFramer.send`: [u32_be length][body]. */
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

function resumeOpts(): ResumeOptions {
  return {
    host: '127.0.0.1',
    port: 9999,
    ticket: new Uint8Array([1, 2, 3, 4]),
    serverPubKey: new Uint8Array(32).fill(0xab),
    requestTimeoutMs: 10_000,
  };
}

/** ResumeOkWire positional array produced by `framing.encode`. */
function resumeOkSeed(): Uint8Array {
  return encode([
    new Uint8Array(32).fill(0x01),
    BigInt('1830000000000000000'),
    new Uint8Array([10, 20, 30, 40]),
    BigInt('9999999999999999999'),
    2,
  ]);
}

async function resumeAgainst(body: Uint8Array): Promise<ShamirClient> {
  const { platform, socket } = platformWithSocket();
  socket.pushFrame(body);
  return ShamirClient.resume(platform, resumeOpts());
}

/** Typed byte equality (not JSON, not identity). */
function byteEq(a: Uint8Array, b: Uint8Array): boolean {
  return a.length === b.length && a.every((v, i) => v === b[i]);
}

/** Strict narrowing: a decoded resume_ok must be a positional array. */
function asArr(v: unknown): unknown[] {
  if (!Array.isArray(v)) throw new Error(`expected positional array, got ${String(v)}`);
  return v;
}

/** Strict narrowing: the element must be wire bytes. */
function bytesAt(arr: unknown[], i: number): Uint8Array {
  const v = arr[i];
  if (!(v instanceof Uint8Array)) throw new Error(`expected bytes at [${i}]`);
  return v;
}

describe('session establishment dispatch (resume_ok) under hostile peer frames', () => {
  const seed = resumeOkSeed();

  it('control: fresh fake peer with the valid seed installs the session', async () => {
    // `ShamirClient.resume` resolves a ShamirClient; the caller verifies the
    // installed session through the public accessors in client.ts.
    const client = await resumeAgainst(seed);
    expect(client.sessionId()).toHaveLength(32);
    expect(byteEq(client.sessionId(), bytesAt(asArr(decode(seed)), 0))).toBe(true);
    expect(client.expiresAtNs()).toBe(BigInt('1830000000000000000'));
    expect(
      byteEq(client.resumptionTicket() ?? new Uint8Array(0), bytesAt(asArr(decode(seed)), 2)),
    ).toBe(true);
    expect(client.serverQueryVersion()).toBe(2);
    await client.close();
  });

  it('every single-byte replacement rejects typed; accepted ones differ and round-trip', async () => {
    const mutants = byteMutants(seed);
    let cases = 0;
    let accepted = 0;
    for (const m of mutants) {
      const o = await outcome(() => resumeAgainst(m.bytes), m.name, 2000, m.bytes, m.offset, m.byte);
      if (o.kind === 'rejected') {
        withDiagnostics(m.name, m.bytes, m.offset, m.byte, () => {
          assertTyped(m.name, m.bytes, o.error, m.offset, m.byte);
        });
      } else if (o.kind === 'resolved') {
        accepted++;
        const opened = o.value as ShamirClient;
        withDiagnostics(m.name, m.bytes, m.offset, m.byte, () => {
          const mut = asArr(decode(m.bytes));
          expect(decode(encode(mut))).toEqual(mut);
          expect(byteEq(m.bytes, seed)).toBe(false);
          // The installed session must project exactly the mutated wire
          // fields, through the caller-level accessors.
          expect(byteEq(opened.sessionId(), bytesAt(mut, 0))).toBe(true);
          expect(String(opened.expiresAtNs())).toBe(String(mut[1]));
          const wireTicket = mut[2];
          if (wireTicket instanceof Uint8Array && wireTicket.length > 0) {
            expect(byteEq(opened.resumptionTicket() ?? new Uint8Array(0), wireTicket)).toBe(true);
          } else {
            expect(opened.resumptionTicket()).toBeUndefined();
          }
          expect(opened.serverQueryVersion()).toBe(typeof mut[4] === 'number' ? mut[4] : 0);
        });
        await opened.close();
      } else {
        throw new Error(`HANG ${m.name}`);
      }
      cases++;
    }
    expect(cases).toBe(mutants.length);
    expect(accepted).toBeGreaterThan(0);
  });

  it('empty and proper prefixes reject typed without installing a session', async () => {
    const mutants = prefixMutants(seed);
    let cases = 0;
    for (const m of mutants) {
      const o = await outcome(() => resumeAgainst(m.bytes), m.name, 2000, m.bytes);
      withDiagnostics(m.name, m.bytes, m.offset, undefined, () => {
        expect(o.kind).toBe('rejected');
        assertTyped(m.name, m.bytes, (o as { error: unknown }).error, m.offset);
      });
      cases++;
    }
    expect(cases).toBe(mutants.length);
  });

  it('64 pseudo-random byte strings reject typed within the per-case bound', async () => {
    const mutants = randomMutants(seed, 64, 0x2a7ee1);
    let cases = 0;
    for (const m of mutants) {
      const o = await outcome(() => resumeAgainst(m.bytes), m.name, 2000, m.bytes);
      withDiagnostics(m.name, m.bytes, m.offset, undefined, () => {
        expect(o.kind).toBe('rejected');
        assertTyped(m.name, m.bytes, (o as { error: unknown }).error, m.offset);
      });
      cases++;
    }
    expect(cases).toBe(mutants.length);
  });

  it('msgpack header count rewrites (parsed marker) reject typed without a session', async () => {
    const mutants = countMutants(seed);
    // Corpus is exactly the representable mutations, each a real change.
    assertCountCorpus(seed, mutants, 3);
    let cases = 0;
    for (const m of mutants) {
      const o = await outcome(() => resumeAgainst(m.bytes), m.name, 2000, m.bytes, m.offset, m.byte);
      withDiagnostics(m.name, m.bytes, m.offset, m.byte, () => {
        expect(o.kind).toBe('rejected');
        assertTyped(m.name, m.bytes, (o as { error: unknown }).error, m.offset, m.byte);
      });
      cases++;
    }
    expect(cases).toBe(mutants.length);
  });

  it.each([
    ['non-bytes session id', encode(['not-bytes', 5n])],
    ['short session id', encode([new Uint8Array(16), 5n])],
  ])('header-shaped mutant %s rejects typed (%#)', async (_name, body) => {
    const o = await outcome(() => resumeAgainst(body), _name, 2000, body);
    expect(o.kind).toBe('rejected');
    assertTyped(_name, body, (o as { error: unknown }).error);
  });

  /**
   * RED ORACLE (suspected production defect, kept red on purpose)
   * resume.ts:155-157 reads the expiry with a bare BigInt(...) cast: a
   * shaped-valid resume_ok that omits the expiry (a 1-element array) throws
   * an untyped TypeError instead of a typed rejection.
   */
  async function red_resume_ok_missing_expiry_throws_typeerror(): Promise<void> {
    const body = encode([new Uint8Array(32).fill(0x01)]);
    const o = await outcome(() => resumeAgainst(body), 'red_resume_ok_missing_expiry', 2000, body, 0);
    expect(o.kind).toBe('rejected');
    const error = (o as { error: unknown }).error;
    // Typed-outcome oracle: must NOT be RangeError/TypeError. Fails today.
    expect(error instanceof RangeError || error instanceof TypeError).toBe(false);
  }

  /**
   * RED ORACLE (suspected production defect, kept red on purpose)
   * resume.ts:155-157: a float64 expiry (msgpack float 1.5) reaches the same
   * bare BigInt(...) cast and throws an untyped RangeError.
   */
  async function red_resume_ok_fractional_expiry_throws_rangeerror(): Promise<void> {
    const body = encode([new Uint8Array(32).fill(0x02), 1.5]);
    const o = await outcome(() => resumeAgainst(body), 'red_resume_ok_fractional_expiry', 2000, body, 0);
    expect(o.kind).toBe('rejected');
    const error = (o as { error: unknown }).error;
    expect(error instanceof RangeError || error instanceof TypeError).toBe(false);
  }

  /**
   * RED ORACLE (suspected production defect, kept red on purpose)
   * resume.ts:137-144 decodes resume_ok into `unknown[] | { error?: string }`
   * with no null guard: a nil frame decodes to null, `!Array.isArray(null)`
   * holds, and `errMap.error` on null throws an untyped TypeError instead of
   * the typed non-array refusal.
   */
  async function red_resume_ok_nil_frame_throws_typeerror(): Promise<void> {
    const body = encode(null);
    const o = await outcome(() => resumeAgainst(body), 'red_resume_ok_nil_frame', 2000, body, 0);
    expect(o.kind).toBe('rejected');
    const error = (o as { error: unknown }).error;
    expect(error instanceof RangeError || error instanceof TypeError).toBe(false);
  }

  it('red_resume_ok_missing_expiry_throws_typeerror (kept red on purpose)', async () => {
    await red_resume_ok_missing_expiry_throws_typeerror();
  });

  it('red_resume_ok_fractional_expiry_throws_rangeerror (kept red on purpose)', async () => {
    await red_resume_ok_fractional_expiry_throws_rangeerror();
  });

  it('red_resume_ok_nil_frame_throws_typeerror (kept red on purpose)', async () => {
    await red_resume_ok_nil_frame_throws_typeerror();
  });
});
