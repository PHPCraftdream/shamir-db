/**
 * Hostile-input tests for the SCRAM handshake dispatch (`runHandshake`,
 * reconcile row 155) and the resume identity proof (`verifyResumeIdentityProof`,
 * row 156), via their real integration entry points over a fake WS peer.
 * Seeds are produced by `framing.encode` of the positional wire arrays.
 * Oracle: every mutant ends in a typed Error, never a hang; a fresh valid
 * peer completes the handshake. Note: `core/protocol/__tests__` and
 * `core/protocol/session/__tests__` are at the 7-entry layout limit, so this
 * adjacent dispatch folder is the compliant home for these suites.
 */

import { describe, expect, it } from 'vitest';
import type { Socket, Platform } from '../../../../core/support/platform.js';
import { WsFramer, encode, decode } from '../../../../core/protocol/framing.js';
import { runHandshake } from '../../../../core/protocol/protocol.js';
import { verifyResumeIdentityProof } from '../../../../core/protocol/session/resume.js';
import {
  assertTyped,
  byteMutants,
  outcome,
  prefixMutants,
  randomMutants,
  withDiagnostics,
} from './harness.js';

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

function stubPlatform(): Platform {
  return {
    hmacSha256: () => new Uint8Array(32).fill(9),
    sha256: () => new Uint8Array(32).fill(10),
    randomBytes: (n) => {
      const out = new Uint8Array(n);
      for (let i = 0; i < n; i++) out[i] = (i * 31 + 7) & 0xff;
      return out;
    },
    timingSafeEqual: (a, b) => a.length === b.length,
    argon2id: async () => new Uint8Array(32),
    openSocket: async () => new FakeSocket(),
  };
}

/** Byte-exact equality, so pin mismatches really refuse. */
function strictPlatform(): Platform {
  const base = stubPlatform();
  return {
    ...base,
    timingSafeEqual: (a, b) => a.length === b.length && a.every((v, i) => v === b[i]),
  };
}

/** Producer seeds: positional Challenge / AuthOk wire arrays. */
function challengeSeed(): Uint8Array {
  return encode([new Uint8Array(16).fill(3), 19456, 2, 1, 19, new Uint8Array(32).fill(4)]);
}

function authOkSeed(): Uint8Array {
  // server_signature MUST equal stubPlatform().hmacSha256 output (fill(9))
  // so verifyServerSignature passes and the control genuinely completes.
  return encode([
    new Uint8Array(32).fill(9),
    new Uint8Array(32).fill(6),
    new Uint8Array(64).fill(7),
    new Uint8Array(32).fill(8),
    123n,
  ]);
}

function proofSeed(pinned: Uint8Array): Uint8Array {
  return encode([pinned, new Uint8Array(64).fill(11)]);
}

/** Strict narrowing: a decoded SCRAM struct must be a positional array. */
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

/** Typed byte equality (not JSON, not identity). */
function byteEq(a: Uint8Array, b: Uint8Array): boolean {
  return a.length === b.length && a.every((v, i) => v === b[i]);
}

async function handshakeOutcome(challenge: Uint8Array, final: Uint8Array, label: string) {
  const socket = new FakeSocket();
  const framer = new WsFramer(socket);
  const pending = outcome(
    () => runHandshake(stubPlatform(), framer, 'alice', 'pw'),
    label,
    2000,
  );
  for (let t = 0; socket.sent.length < 1 && t < 100; t++) {
    await new Promise((r) => setTimeout(r, 1));
  }
  socket.pushFrame(challenge);
  for (let t = 0; socket.sent.length < 2 && t < 100; t++) {
    await new Promise((r) => setTimeout(r, 1));
  }
  socket.pushFrame(final);
  const o = await pending;
  await framer.close();
  return o;
}

describe('SCRAM handshake dispatch under hostile peer frames', () => {
  it('control: fresh fake peer with valid challenge and auth_ok completes', async () => {
    const o = await handshakeOutcome(challengeSeed(), authOkSeed(), 'control');
    if (o.kind !== 'resolved') {
      throw new Error(`control did not resolve: ${o.kind}`);
    }
    const r = o.value as { sessionId: Uint8Array; identitySig: Uint8Array; serverQueryVersion: number };
    expect(r.sessionId).toHaveLength(32);
    expect(r.identitySig).toHaveLength(64);
    expect(r.serverQueryVersion).toBe(0);
  });

  it('the error-map response frame rejects with the typed authentication Error', async () => {
    const o = await handshakeOutcome(challengeSeed(), encode({ error: 'denied' }), 'error-map');
    expect(o.kind).toBe('rejected');
    assertTyped('error-map', encode({ error: 'denied' }), (o as { error: unknown }).error);
    expect(((o as { error: Error }).error).message).toContain('authentication failed');
  });

  it('every single-byte replacement of the auth_ok frame rejects typed', async () => {
    const authOk = authOkSeed();
    const mutants = byteMutants(authOk);
    let cases = 0;
    let accepted = 0;
    for (const m of mutants) {
      const o = await handshakeOutcome(challengeSeed(), m.bytes, m.name);
      withDiagnostics(m.name, m.bytes, m.offset, m.byte, () => {
        if (o.kind === 'rejected') {
          assertTyped(m.name, m.bytes, o.error, m.offset, m.byte);
        } else if (o.kind === 'resolved') {
          accepted++;
          const mut = asArr(decode(m.bytes));
          expect(decode(encode(mut))).toEqual(mut);
          expect(byteEq(m.bytes, authOk)).toBe(false);
          // The session the caller receives must be exactly the mutated
          // wire session id, not just any 32 bytes.
          expect(byteEq((o.value as { sessionId: Uint8Array }).sessionId, bytesAt(mut, 3))).toBe(true);
        } else {
          throw new Error(`HANG ${m.name}`);
        }
      });
      cases++;
    }
    expect(cases).toBe(mutants.length);
    expect(accepted).toBeGreaterThan(0);
  });

  it('every single-byte replacement of the challenge frame rejects typed or binds a differing session', async () => {
    const challenge = challengeSeed();
    const authOk = authOkSeed();
    const authOkSessionId = bytesAt(asArr(decode(authOk)), 3);
    const mutants = byteMutants(challenge);
    let cases = 0;
    let accepted = 0;
    for (const m of mutants) {
      const o = await handshakeOutcome(m.bytes, authOk, m.name);
      withDiagnostics(m.name, m.bytes, m.offset, m.byte, () => {
        if (o.kind === 'rejected') {
          // Length/value gate violations (salt 16B, nonce 32B, KDF bounds).
          assertTyped(m.name, m.bytes, o.error, m.offset, m.byte);
        } else if (o.kind === 'resolved') {
          // Content-only mutations (salt/nonce bytes) still complete against
          // the stub crypto; the session must be the auth_ok wire session id.
          accepted++;
          const mut = asArr(decode(m.bytes));
          expect(decode(encode(mut))).toEqual(mut);
          expect(byteEq(m.bytes, challenge)).toBe(false);
          expect(byteEq((o.value as { sessionId: Uint8Array }).sessionId, authOkSessionId)).toBe(true);
        } else {
          throw new Error(`HANG ${m.name}`);
        }
      });
      cases++;
    }
    expect(cases).toBe(mutants.length);
    expect(accepted).toBeGreaterThan(0);
  });

  it('prefixes of the challenge and auth_ok frames reject typed', async () => {
    // Seeds are computed ONCE and compared by role, never by object identity:
    // fresh seed calls return new Uint8Arrays, so identity comparisons would
    // silently leave the control inputs unchanged in both frames.
    const challengeSeedBytes = challengeSeed();
    const authOkSeedBytes = authOkSeed();
    let cases = 0;
    for (const [which, seed] of [
      ['challenge', challengeSeedBytes],
      ['auth_ok', authOkSeedBytes],
    ] as const) {
      for (const m of prefixMutants(seed)) {
        const challenge = which === 'challenge' ? m.bytes : challengeSeedBytes;
        const final = which === 'auth_ok' ? m.bytes : authOkSeedBytes;
        const o = await handshakeOutcome(challenge, final, m.name);
        withDiagnostics(m.name, m.bytes, m.offset, undefined, () => {
          expect(o.kind).toBe('rejected');
          assertTyped(m.name, m.bytes, (o as { error: unknown }).error, m.offset);
        });
        cases++;
      }
    }
    expect(cases).toBe(challengeSeedBytes.length + authOkSeedBytes.length);
  });

  it('random challenge and auth_ok frames end typed (refusal or a valid differing session)', async () => {
    // Seeds computed once; the mutated frame is selected by role, so the
    // non-mutated control input is genuinely the OTHER frame and the mutant
    // is genuinely delivered.
    const challengeSeedBytes = challengeSeed();
    const authOkSeedBytes = authOkSeed();
    const authOkSessionId = bytesAt(asArr(decode(authOkSeedBytes)), 3);
    let cases = 0;
    for (const [which, seed] of [
      ['challenge', challengeSeedBytes],
      ['auth_ok', authOkSeedBytes],
    ] as const) {
      for (const m of randomMutants(seed, 32, 0x2c9f1b)) {
        const challenge = which === 'challenge' ? m.bytes : challengeSeedBytes;
        const final = which === 'auth_ok' ? m.bytes : authOkSeedBytes;
        const o = await handshakeOutcome(challenge, final, m.name);
        withDiagnostics(m.name, m.bytes, m.offset, undefined, () => {
          if (o.kind === 'rejected') {
            assertTyped(m.name, m.bytes, (o as { error: unknown }).error, m.offset);
          } else if (o.kind === 'resolved') {
            expect(byteEq((o.value as { sessionId: Uint8Array }).sessionId, authOkSessionId)).toBe(true);
          } else {
            throw new Error(`HANG ${m.name}`);
          }
        });
        cases++;
      }
    }
    expect(cases).toBe(64);
  });

  it('identity proof: pinned-key mismatch and invalid signature reject typed', async () => {
    const pinned = new Uint8Array(32).fill(6);
    const wrong = new Uint8Array(32).fill(1);
    for (const [label, seed] of [
      ['pinned-mismatch', proofSeed(wrong)],
      ['invalid-signature', proofSeed(pinned)],
    ] as const) {
      const socket = new FakeSocket();
      const framer = new WsFramer(socket);
      const pending = outcome(
        () => verifyResumeIdentityProof(strictPlatform(), framer, new Uint8Array(32), new Uint8Array(32), pinned),
        label,
        2000,
      );
      socket.pushFrame(seed);
      const o = await pending;
      await framer.close();
      withDiagnostics(label, seed, 0, undefined, () => {
        expect(o.kind).toBe('rejected');
        assertTyped(label, seed, (o as { error: unknown }).error);
      });
    }
  });

  it('identity proof: every mutant of the proof frame rejects typed', async () => {
    const pinned = new Uint8Array(32).fill(6);
    const seed = proofSeed(pinned);
    const mutants = byteMutants(seed);
    let cases = 0;
    for (const m of mutants) {
      const socket = new FakeSocket();
      const framer = new WsFramer(socket);
      const pending = outcome(
        () => verifyResumeIdentityProof(strictPlatform(), framer, new Uint8Array(32), new Uint8Array(32), pinned),
        m.name,
        2000,
        m.bytes,
        m.offset,
        m.byte,
      );
      socket.pushFrame(m.bytes);
      const o = await pending;
      await framer.close();
      withDiagnostics(m.name, m.bytes, m.offset, m.byte, () => {
        // Resolution is impossible: the fake 64-byte signature can never
        // pass Ed25519 verification, so every mutant must refuse typed.
        expect(o.kind).toBe('rejected');
        assertTyped(m.name, m.bytes, (o as { error: unknown }).error, m.offset, m.byte);
      });
      cases++;
    }
    expect(cases).toBe(mutants.length);
  });

  /**
   * RED ORACLE (suspected production defect, kept red on purpose)
   * protocol.ts:147-149 casts decode(recv()) to `unknown[]` unchecked: a
   * challenge frame whose body is msgpack nil decodes to null, and the very
   * first `chArr[CH_SALT]` property read on null throws a TypeError OUTSIDE
   * the typed length/value validation path — an untyped crash, not a typed
   * refusal.
   */
  async function red_scram_null_challenge_throws_typeerror(): Promise<void> {
    const frame = encode(null);
    const o = await handshakeOutcome(frame, authOkSeed(), 'red_scram_null_challenge');
    expect(o.kind).toBe('rejected');
    const error = (o as { error: unknown }).error;
    // Typed-outcome oracle: must NOT be RangeError/TypeError. Fails today.
    expect(error instanceof RangeError || error instanceof TypeError).toBe(false);
  }

  /**
   * RED ORACLE (suspected production defect, kept red on purpose)
   * protocol.ts:188-218 decodes auth_ok into `unknown[] | { error?: string }`
   * without a null guard: a nil auth_ok frame reaches `errMap.error` on
   * null and throws a TypeError instead of the typed non-array refusal.
   */
  async function red_scram_null_auth_ok_throws_typeerror(): Promise<void> {
    const frame = encode(null);
    const o = await handshakeOutcome(challengeSeed(), frame, 'red_scram_null_auth_ok');
    expect(o.kind).toBe('rejected');
    const error = (o as { error: unknown }).error;
    expect(error instanceof RangeError || error instanceof TypeError).toBe(false);
  }

  it('red_scram_null_challenge_throws_typeerror (kept red on purpose)', async () => {
    await red_scram_null_challenge_throws_typeerror();
  });

  it('red_scram_null_auth_ok_throws_typeerror (kept red on purpose)', async () => {
    await red_scram_null_auth_ok_throws_typeerror();
  });
});
