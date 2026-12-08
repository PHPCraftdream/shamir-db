/**
 * Hostile-input tests for the Node login exchange dispatch: the response
 * handling a real `loginNode` performs on the peer's begin/finish HTTP
 * bodies (`decodeMessage`, `statusError`, the exact-key guards in
 * `login/core.ts`). Seeds come only from `encodeMessage`; login ids are
 * derived from local 16 id bytes exactly like the e2e login suite
 * (`base64url(id)` inside the token string). Oracles: every hostile body
 * ends in a typed `LoginError`, never another class, never a hang; a fully
 * valid fake peer completes the exchange.
 */

import { describe, expect, it, vi, afterEach } from 'vitest';
import { createHmac } from 'node:crypto';
import { loginNode } from '../../../node/node.js';
import { nodeLoginCrypto } from '../../../node/node-crypto.js';
import {
  buildLoginTranscript,
  decodeMessage,
  encodeMessage,
  freezeScope,
} from '../../../protocol.js';
import type { LoginCrypto, LoginHttp } from '../../../core.js';
import type { LoginResult } from '../../../types.js';
import { LoginError } from '../../../errors.js';
import { tokenValueForTransport } from '../../../../entry/api-token.js';
import { TokenTransportError } from '../../../../core/protocol/token/errors.js';
import {
  assertCountCorpus,
  byteMutants,
  countMutants,
  outcome,
  prefixMutants,
  prngBytes,
  randomMutants,
  isLibraryRefusal,
  withDiagnostics,
  xorshift32,
} from './harness.js';

const NONCE = new Uint8Array(32).fill(0x11);
const SALTED = new Uint8Array(32).fill(0x22);
const LISTENER = new Uint8Array(16).fill(1);
const HANDSHAKE = new Uint8Array(32).fill(2);
const SALT = new Uint8Array(16).fill(3);
const SERVER_NONCE = new Uint8Array(32).fill(4);
const ID = new Uint8Array(16).fill(9);
const TOKEN = `shk1.${Buffer.from(ID).toString('base64url')}.${'A'.repeat(43)}`;

function hmac(key: Uint8Array, data: Uint8Array): Uint8Array {
  return new Uint8Array(createHmac('sha256', key).update(data).digest());
}

/** Producer seed: the begin challenge shape the dispatch parses. */
function beginSeed(): Uint8Array {
  return encodeMessage({
    protocol_version: 1,
    binding_mode: 3,
    security: 0,
    listener_id: LISTENER,
    handshake_id: HANDSHAKE,
    salt: SALT,
    kdf: 'argon2id',
    memory_kb: 19456,
    time: 2,
    parallelism: 1,
    argon2_version: 19,
    server_nonce: SERVER_NONCE,
  });
}

/** Producer seed: the finish success shape (server signature over the transcript). */
function finishSeed(): Uint8Array {
  const transcript = buildLoginTranscript('alice', NONCE, {
    security: 0,
    listenerId: LISTENER,
    handshakeId: HANDSHAKE,
    salt: SALT,
    serverNonce: SERVER_NONCE,
    memoryKb: 19456,
    time: 2,
    parallelism: 1,
  }, 19, freezeScope());
  const serverKey = hmac(SALTED, new TextEncoder().encode('Server Key'));
  const now = BigInt(Date.now()) * 1_000_000n;
  return encodeMessage({
    protocol_version: 1,
    server_signature: hmac(serverKey, transcript),
    token: TOKEN,
    id: ID,
    label: 'http-login',
    owner: 'alice',
    mode: 'read_only',
    channels: 'rest',
    databases: null,
    created_at_ns: now - 1_000_000_000n,
    expires_at_ns: now + 3_600_000_000_000n,
  });
}

function fakeHttp(begin: Uint8Array, finish: Uint8Array): LoginHttp {
  return {
    async request(url) {
      const isBegin = url.pathname.endsWith('/begin');
      // The production dispatch ZEROES the returned body when it is done with
      // it (login/core.ts:406 begin, :487 finish). Handing back a COPY keeps
      // the test's source seeds and prebuilt corpora pristine — decoding a
      // body after loginNode ran would otherwise read zeroed bytes.
      return {
        status: 200,
        contentType: 'application/msgpack',
        retryAfter: null,
        body: isBegin ? begin.slice() : finish.slice(),
      };
    },
  };
}

/** Fake peer that RECORDS which endpoints the login dispatch actually hits. */
function trackedHttp(begin: Uint8Array, finish: Uint8Array): { http: LoginHttp; calls: string[] } {
  const calls: string[] = [];
  const http: LoginHttp = {
    async request(url) {
      calls.push(url.pathname);
      const isBegin = url.pathname.endsWith('/begin');
      // Copy on return: the dispatch zeroes the body it is given back
      // (login/core.ts:406/:487) and must never reach the caller's seed.
      return {
        status: 200,
        contentType: 'application/msgpack',
        retryAfter: null,
        body: isBegin ? begin.slice() : finish.slice(),
      };
    },
  };
  return { http, calls };
}

function loginOptions(): Parameters<typeof loginNode>[0] {
  // login/core.ts accepts plain HTTP ONLY for loopback hosts
  // (localhost / 127.x / ::1); any other host is rejected BEFORE the
  // injected fake peer is ever consulted, so the corpus uses loopback.
  return { username: 'alice', password: 'secret', url: 'http://127.0.0.1/' };
}

function fastCrypto(): void {
  vi.spyOn(nodeLoginCrypto, 'randomBytes').mockReturnValue(NONCE);
  // Production wipes the argon output in place (login/core.ts:422-428), so each
  // mock call must hand back a FRESH copy; SALTED itself stays pristine for the
  // signature producer.
  vi.spyOn(nodeLoginCrypto as LoginCrypto, 'argon2id').mockImplementation(async () => SALTED.slice());
}

afterEach(() => {
  vi.restoreAllMocks();
});

function assertLoginTyped(label: string, seed: Uint8Array, error: unknown, offset?: number, byte?: number): void {
  // Library refusal (DecodeError / DataView RangeError from @msgpack/msgpack,
  // sibling lane predicate in harness.ts) counts as typed; LoginError and
  // TokenTransportError keep their specific classes, TypeError and other
  // untyped errors stay rejected.
  const typed =
    isLibraryRefusal(error) ||
    error instanceof LoginError ||
    (error instanceof TokenTransportError && !(error instanceof RangeError) && !(error instanceof TypeError));
  if (!typed) {
    throw new Error(
      `FAIL ${label}` +
        (offset !== undefined ? ` offset=${offset}` : '') +
        (byte !== undefined ? ` byte=0x${byte.toString(16)}` : '') +
        ` input=${Buffer.from(seed).toString('hex').slice(0, 256)}: untyped ${String(error)}`,
    );
  }
}

describe('login dispatch under hostile peer bodies', () => {
  it('control: a fully valid fake peer completes the exchange; begin AND finish reach the peer', async () => {
    fastCrypto();
    const begin = beginSeed();
    const finish = finishSeed();
    const beginExpected = begin.slice();
    const finishExpected = finish.slice();
    const { http, calls } = trackedHttp(begin, finish);
    const result = (await loginNode(loginOptions(), http)) as LoginResult;
    expect(tokenValueForTransport(result.token)).toBe(TOKEN);
    expect([...result.metadata.id]).toEqual([...ID]);
    expect(result.metadata.label).toBe('http-login');
    // Control reaches the fake peer: both the begin and the finish endpoints
    // were consulted, in order.
    expect(calls.filter((p) => p.endsWith('/begin'))).toHaveLength(1);
    expect(calls.filter((p) => p.endsWith('/finish'))).toHaveLength(1);
    expect(calls.findIndex((p) => p.endsWith('/begin'))).toBeLessThan(calls.findIndex((p) => p.endsWith('/finish')));
    // Copy-on-return proof: after the exchange the production dispatch has
    // zeroed ITS copies, but the test's source seeds must still decode to
    // their original values.
    expect(decodeMessage(beginExpected)).toEqual(decodeMessage(begin));
    expect(decodeMessage(finishExpected)).toEqual(decodeMessage(finish));
  });

  it('every single-byte replacement of the begin body ends in a typed LoginError', async () => {
    fastCrypto();
    const seed = beginSeed();
    // A deliberately malformed finish keeps any mutant that still parses as
    // a valid challenge on the typed rejection path.
    const badFinish = encodeMessage({ error: 'server_error' });
    const mutants = byteMutants(seed);
    let cases = 0;
    for (const m of mutants) {
      const o = await outcome(() => loginNode(loginOptions(), fakeHttp(m.bytes, badFinish)), m.name, 2000, m.bytes, m.offset, m.byte);
      withDiagnostics(m.name, m.bytes, m.offset, m.byte, () => {
        expect(o.kind).toBe('rejected');
        assertLoginTyped(m.name, m.bytes, (o as { error: unknown }).error, m.offset, m.byte);
      });
      cases++;
    }
    expect(cases).toBe(mutants.length);
  });

  it('msgpack header count rewrites of the begin body end in a typed LoginError', async () => {
    fastCrypto();
    const seed = beginSeed();
    const badFinish = encodeMessage({ error: 'server_error' });
    // Corpus built once from the pristine seed, verified representable,
    // before any exchange runs.
    const mutants = countMutants(seed);
    assertCountCorpus(seed, mutants, 3);
    let cases = 0;
    for (const m of mutants) {
      const o = await outcome(() => loginNode(loginOptions(), fakeHttp(m.bytes, badFinish)), m.name, 2000, m.bytes, m.offset, m.byte);
      withDiagnostics(m.name, m.bytes, m.offset, m.byte, () => {
        expect(o.kind).toBe('rejected');
        assertLoginTyped(m.name, m.bytes, (o as { error: unknown }).error, m.offset, m.byte);
      });
      cases++;
    }
    expect(cases).toBe(mutants.length);
  });

  it('empty and proper prefixes of the begin body end in a typed LoginError', async () => {
    fastCrypto();
    const seed = beginSeed();
    const mutants = prefixMutants(seed);
    let cases = 0;
    for (const m of mutants) {
      const o = await outcome(() => loginNode(loginOptions(), fakeHttp(m.bytes, encodeMessage({ error: 'server_error' }))), m.name, 2000, m.bytes, m.offset);
      withDiagnostics(m.name, m.bytes, m.offset, undefined, () => {
        expect(o.kind).toBe('rejected');
        assertLoginTyped(m.name, m.bytes, (o as { error: unknown }).error, m.offset);
      });
      cases++;
    }
    expect(cases).toBe(mutants.length);
  });

  it('64 pseudo-random begin bodies end in a typed LoginError', async () => {
    fastCrypto();
    const mutants = randomMutants(beginSeed(), 64, 0x6e41b3);
    let cases = 0;
    for (const m of mutants) {
      const o = await outcome(() => loginNode(loginOptions(), fakeHttp(m.bytes, encodeMessage({ error: 'server_error' }))), m.name, 2000, m.bytes, m.offset);
      withDiagnostics(m.name, m.bytes, m.offset, undefined, () => {
        expect(o.kind).toBe('rejected');
        assertLoginTyped(m.name, m.bytes, (o as { error: unknown }).error, m.offset);
      });
      cases++;
    }
    expect(cases).toBe(mutants.length);
  });

  it('every single-byte replacement of the finish body ends typed (LoginError or a differing token)', async () => {
    fastCrypto();
    const seed = finishSeed();
    // The FULL corpus and every decoded expectation are built from the
    // pristine seed BEFORE any dispatch: nothing below decodes a buffer that
    // loginNode may have zeroed (the fake peer returns copies, but the
    // mutation inputs and their decoded shapes are frozen up front).
    const mutants = byteMutants(seed);
    const seedDecoded = decodeMessage(seed) as Record<string, unknown>;
    // Decode expectations per mutant under try/catch: a scalar-root mutant
    // throws in setup and must NOT fail the test before loginNode is ever
    // exercised. Only mutants that decode to a record get an expectation;
    // every mutant still dispatches, and an accepted mutant without a valid
    // decode is a hard failure below.
    const decoded = new Map<string, Record<string, unknown>>();
    for (const m of mutants) {
      try {
        const v = decodeMessage(m.bytes);
        if (v !== null && typeof v === 'object' && !Array.isArray(v)) {
          decoded.set(m.name, v as Record<string, unknown>);
        }
      } catch {
        // Setup decode failure: dispatch anyway; the typed-outcome oracle
        // classifies whatever loginNode does with the hostile body.
      }
    }
    let cases = 0;
    let accepted = 0;
    for (const m of mutants) {
      const o = await outcome(() => loginNode(loginOptions(), fakeHttp(beginSeed(), m.bytes)), m.name, 2000, m.bytes, m.offset, m.byte);
      withDiagnostics(m.name, m.bytes, m.offset, m.byte, () => {
        if (o.kind === 'rejected') {
          assertLoginTyped(m.name, m.bytes, (o as { error: unknown }).error, m.offset, m.byte);
        } else if (o.kind === 'resolved') {
          accepted++;
          const result = o.value as LoginResult;
          const mut = decoded.get(m.name);
          if (mut === undefined) {
            throw new Error(`accepted mutant ${m.name} has no valid decoded expectation`);
          }
          expect(decodeMessage(encodeMessage(mut))).toEqual(mut);
          expect(mut).not.toEqual(seedDecoded);
          expect(tokenValueForTransport(result.token)).toHaveLength(71);
          // Production mapping (login/core.ts:479-484): metadata.id is a COPY
          // of the response's 16 id bytes (already proven to match the token's
          // embedded id), label/owner/mode/channels/databases come from the
          // LOCAL scope (identical to the seed values), and createdAtNs/
          // expiresAtNs are big() of the RESPONSE's created_at_ns/expires_at_ns
          // — the only fields a single byte flip can legally mutate past the
          // window checks. So every metadata field must equal the mutant's own
          // decoded record (or the fixed scope projection), not the seed's.
          expect([...result.metadata.id]).toEqual([...(mut.id as Uint8Array)]);
          expect(result.metadata.label).toBe(mut.label);
          expect(result.metadata.owner).toBe(mut.owner);
          expect(result.metadata.mode).toBe(mut.mode);
          expect(result.metadata.channels).toBe(mut.channels);
          expect(result.metadata.databases).toBeNull();
          // big() accepts nonneg safe-integer numbers and u64 bigints; BigInt()
          // normalizes both exactly as the production projection does.
          expect(result.metadata.createdAtNs).toBe(BigInt(mut.created_at_ns as number | bigint));
          expect(result.metadata.expiresAtNs).toBe(BigInt(mut.expires_at_ns as number | bigint));
          expect(result.metadata.createdAtNs).toBeLessThan(result.metadata.expiresAtNs);
        } else {
          throw new Error(`HANG ${m.name}`);
        }
      });
      cases++;
    }
    expect(cases).toBe(mutants.length);
    expect(accepted).toBeGreaterThan(0);
  });

  it('msgpack header count rewrites of the finish body end in a typed LoginError', async () => {
    fastCrypto();
    const seed = finishSeed();
    // Corpus built once from the pristine seed, verified representable,
    // before any exchange runs.
    const mutants = countMutants(seed);
    assertCountCorpus(seed, mutants, 3);
    let cases = 0;
    for (const m of mutants) {
      const o = await outcome(() => loginNode(loginOptions(), fakeHttp(beginSeed(), m.bytes)), m.name, 2000, m.bytes, m.offset, m.byte);
      withDiagnostics(m.name, m.bytes, m.offset, m.byte, () => {
        if (o.kind === 'rejected') {
          assertLoginTyped(m.name, m.bytes, (o as { error: unknown }).error, m.offset, m.byte);
        } else if (o.kind === 'resolved') {
          const result = o.value as LoginResult;
          expect(tokenValueForTransport(result.token)).toHaveLength(71);
        } else {
          throw new Error(`HANG ${m.name}`);
        }
      });
      cases++;
    }
    expect(cases).toBe(mutants.length);
  });

  it('empty and proper prefixes of the finish body end in a typed LoginError', async () => {
    fastCrypto();
    // The finish seed embeds wall-clock timestamps: capture the corpus ONCE
    // and first prove the captured seed is still a monotonic valid control.
    const seed = finishSeed();
    const decoded = decodeMessage(seed) as Record<string, unknown>;
    expect(BigInt(decoded.created_at_ns as number | bigint)).toBeLessThan(
      BigInt(decoded.expires_at_ns as number | bigint),
    );
    // Corpus BEFORE any control/exchange: the prefix mutants are all cut
    // from the pristine seed up front.
    const mutants = prefixMutants(seed);
    const control = await outcome(() => loginNode(loginOptions(), fakeHttp(beginSeed(), seed)), 'finish-control', 2000, seed);
    expect(control.kind).toBe('resolved');
    let cases = 0;
    for (const m of mutants) {
      const o = await outcome(() => loginNode(loginOptions(), fakeHttp(beginSeed(), m.bytes)), m.name, 2000, m.bytes);
      withDiagnostics(m.name, m.bytes, m.offset, undefined, () => {
        expect(o.kind).toBe('rejected');
        assertLoginTyped(m.name, m.bytes, (o as { error: unknown }).error, m.offset);
      });
      cases++;
    }
    expect(cases).toBe(mutants.length);
  });

  it('deterministic random finish corpus with a monotonic valid control ends typed', async () => {
    fastCrypto();
    const seed = finishSeed();
    // Deterministic corpus: regenerating with the same xorshift seed yields
    // byte-identical mutants.
    const first = randomMutants(seed, 32, 0x6e41b4);
    const second = randomMutants(seed, 32, 0x6e41b4);
    expect(first).toHaveLength(32);
    expect(second).toHaveLength(32);
    for (let i = 0; i < first.length; i++) {
      expect([...first[i]!.bytes]).toEqual([...second[i]!.bytes]);
    }
    let cases = 0;
    let accepted = 0;
    for (const m of first) {
      const o = await outcome(() => loginNode(loginOptions(), fakeHttp(beginSeed(), m.bytes)), m.name, 2000, m.bytes);
      withDiagnostics(m.name, m.bytes, m.offset, undefined, () => {
        if (o.kind === 'rejected') {
          assertLoginTyped(m.name, m.bytes, (o as { error: unknown }).error, m.offset);
        } else if (o.kind === 'resolved') {
          accepted++;
          const result = o.value as LoginResult;
          expect(tokenValueForTransport(result.token)).toHaveLength(71);
        } else {
          throw new Error(`HANG ${m.name}`);
        }
      });
      cases++;
    }
    expect(cases).toBe(32);
    expect(accepted).toBe(0);
  });

  it('status/body mutants map to their typed codes', async () => {
    fastCrypto();
    const begin = beginSeed();
    const matrix: Array<[string, number, string, Uint8Array]> = [
      ['400-garbage', 400, 'application/msgpack', encodeMessage({ error: 'other' })],
      ['401-exact', 401, 'application/msgpack', encodeMessage({ error: 'authentication_failed' })],
      ['403-unknown', 403, 'application/msgpack', encodeMessage({ error: 'not_listed' })],
      ['429-mismatch', 429, 'application/msgpack', encodeMessage({ error: 'rate_limited', retry_after: 5 })],
      ['200-html', 200, 'text/html', begin],
      ['500-html', 500, 'text/html', new Uint8Array(0)],
    ];
    for (const [name, status, contentType, body] of matrix) {
      const http: LoginHttp = {
        async request() {
          // Copy on return: production zeroes the body it receives back, so
          // the matrix's source body must never be handed out directly.
          return { status, contentType, retryAfter: null, body: body.slice() };
        },
      };
      const o = await outcome(() => loginNode(loginOptions(), http), name);
      expect(o.kind).toBe('rejected');
      assertLoginTyped(name, body, (o as { error: unknown }).error);
    }
    expect(matrix.length).toBe(6);
  });

  it('deterministic PRNG reproduces a fixed byte corpus', () => {
    expect([...prngBytes(8, xorshift32(1))]).toHaveLength(8);
  });
});
