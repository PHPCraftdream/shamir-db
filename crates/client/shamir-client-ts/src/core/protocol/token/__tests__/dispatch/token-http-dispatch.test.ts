/**
 * Hostile-input tests for the token HTTP transport dispatch: the response
 * handling a real `TokenHttpTransport.request` performs on the peer's HTTP
 * body (`validateResponse` / `appError`). Seeds use the numeric DB-response
 * codec, never named payload objects. Oracle: every mutant ends in a typed
 * TokenTransportError / ShamirDbError / VisibilityError, never another
 * Error class, never a hang; a fresh valid peer still answers.
 */

import { describe, expect, it } from 'vitest';
import { ApiToken } from '../../../../../entry/api-token.js';
import { TokenHttpTransport } from '../../http.js';
import { TokenTransportError } from '../../errors.js';
import { ShamirDbError } from '../../../../../core/support/errors.js';
import { VisibilityError } from '../../../../../core/visibility/errors.js';
import type { TokenPlatform } from '../../../../../platform/token/types.js';
import { encodeDbResponse } from '../../../../../core/support/wire-dict/root/response.js';
import { encode, decode } from '../../../../../core/protocol/framing.js';
import {
  assertCountCorpus,
  byteMutants,
  countMutants,
  isLibraryRefusal,
  outcome,
  prefixMutants,
  randomMutants,
  withDiagnostics,
} from './harness.js';

const TOKEN = 'shk1.AAAAAAAAAAAAAAAAAAAAAA.AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA';

function peerWith(body: Uint8Array, status = 200, contentType = 'application/msgpack'): TokenHttpTransport {
  const platform = {
    async requestHttp() {
      return {
        status,
        headers: { get: (name: string) => (name === 'content-type' ? contentType : null) },
        body,
      };
    },
    async close() {},
  } as unknown as TokenPlatform;
  return new TokenHttpTransport(new URL('https://t.test'), ApiToken.from(TOKEN), platform);
}

/** Producer seed: the response body shape for a ping. */
function pongSeed(): Uint8Array {
  return Uint8Array.of(0);
}

function batchSeed(): Uint8Array {
  return encodeDbResponse({ kind: 'batch', response: {
      results: {},
      execution_plan: [],
      execution_time_us: 1,
      id: 1,
    } });
}
function assertHttpTyped(label: string, bytes: Uint8Array, error: unknown, offset?: number, byte?: number): void {
  const typed =
    error instanceof TokenTransportError ||
    error instanceof ShamirDbError ||
    error instanceof VisibilityError ||
    isLibraryRefusal(error);
  if (!typed) {
    throw new Error(
      `FAIL ${label}` +
        (offset !== undefined ? ` offset=${offset}` : '') +
        (byte !== undefined ? ` byte=0x${byte.toString(16)}` : '') +
        ` input=${Buffer.from(bytes).toString('hex').slice(0, 256)}: untyped outcome ${String(error)}`,
    );
  }
}

async function requestOutcome(body: Uint8Array, label: string, status = 200, contentType = 'application/msgpack') {
  const transport = peerWith(body, status, contentType);
  return outcome(() => transport.request({ op: 'ping' }), label);
}

describe('token HTTP response dispatch under hostile peer bodies', () => {
  it('control: fresh fake peer, valid pong body resolves', async () => {
    const o = await requestOutcome(pongSeed(), 'control-pong');
    expect(o.kind).toBe('resolved');
    const o2 = await requestOutcome(batchSeed(), 'control-batch');
    expect(o2.kind).toBe('resolved');
  });

  it('every single-byte replacement of the pong body ends typed; accepted ones differ and round-trip', async () => {
    const seed = pongSeed();
    const mutants = byteMutants(seed);
    let cases = 0;
    let accepted = 0;
    let refused = 0;
    for (const m of mutants) {
      const o = await requestOutcome(m.bytes, m.name);
      withDiagnostics(m.name, m.bytes, m.offset, m.byte, () => {
        if (o.kind === 'rejected') {
          refused++;
          assertHttpTyped(m.name, m.bytes, o.error, m.offset, m.byte);
        } else if (o.kind === 'resolved') {
          accepted++;
          const mut = decode(m.bytes) as Record<string, unknown>;
          expect(decode(encode(mut))).toEqual(mut);
          expect(mut).not.toEqual(decode(seed));
        } else {
          throw new Error(`HANG ${m.name}`);
        }
      });
      cases++;
    }
    // Mutation oracle under the adopted library-refusal predicate: every
    // case is EXACTLY ONE of (resolved changed-and-roundtrips) or (typed
    // refusal). The pong seed may be fully refused by today's validation,
    // so `accepted` may legitimately be 0 — it is never REQUIRED — but the
    // mutation space must actually refuse something to be real.
    expect(cases).toBe(mutants.length);
    expect(accepted + refused).toBe(mutants.length);
    expect(refused).toBeGreaterThan(0);
  });

  it('msgpack header count rewrites of the container batch body end typed or resolve a differing value', async () => {
    const seed = batchSeed();
    const mutants = countMutants(seed);
    // Corpus is exactly the representable mutations, each a real change.
    assertCountCorpus(seed, mutants, 3);
    let cases = 0;
    let accepted = 0;
    for (const m of mutants) {
      const o = await requestOutcome(m.bytes, m.name);
      withDiagnostics(m.name, m.bytes, m.offset, m.byte, () => {
        if (o.kind === 'rejected') {
          assertHttpTyped(m.name, m.bytes, o.error, m.offset, m.byte);
        } else if (o.kind === 'resolved') {
          accepted++;
          const mut = decode(m.bytes) as Record<string, unknown>;
          expect(mut).not.toEqual(decode(seed));
        } else {
          throw new Error(`HANG ${m.name}`);
        }
      });
      cases++;
    }
    expect(cases).toBe(mutants.length);
    expect(accepted).toBe(0);
  });

  it('every single-byte replacement of a batch body ends typed or resolves a differing value', async () => {
    const seed = batchSeed();
    const mutants = byteMutants(seed);
    let cases = 0;
    let accepted = 0;
    for (const m of mutants) {
      const transport = peerWith(m.bytes);
      const o = await outcome(() => transport.request({ op: 'ping' }), m.name, 2000, m.bytes, m.offset, m.byte);
      withDiagnostics(m.name, m.bytes, m.offset, m.byte, () => {
        if (o.kind === 'rejected') {
          assertHttpTyped(m.name, m.bytes, o.error, m.offset, m.byte);
        } else if (o.kind === 'resolved') {
          accepted++;
          const mut = decode(m.bytes) as Record<string, unknown>;
          expect(decode(encode(mut))).toEqual(mut);
          expect(mut).not.toEqual(decode(seed));
        } else {
          throw new Error(`HANG ${m.name}`);
        }
      });
      cases++;
    }
    expect(cases).toBe(mutants.length);
    expect(accepted).toBeGreaterThan(0);
  });

  it('msgpack header count rewrites of the batch body end typed or resolve a differing value', async () => {
    const seed = batchSeed();
    const mutants = countMutants(seed);
    // Corpus is exactly the representable mutations, each a real change.
    assertCountCorpus(seed, mutants, 3);
    let cases = 0;
    for (const m of mutants) {
      const transport = peerWith(m.bytes);
      const o = await outcome(() => transport.request({ op: 'ping' }), m.name, 2000, m.bytes, m.offset, m.byte);
      withDiagnostics(m.name, m.bytes, m.offset, m.byte, () => {
        if (o.kind === 'rejected') {
          assertHttpTyped(m.name, m.bytes, o.error, m.offset, m.byte);
        } else if (o.kind === 'resolved') {
          const mut = decode(m.bytes) as Record<string, unknown>;
          expect(mut).not.toEqual(decode(seed));
        } else {
          throw new Error(`HANG ${m.name}`);
        }
      });
      cases++;
    }
    expect(cases).toBe(mutants.length);
  });

  it('empty and proper prefixes end typed (protocol_error), never hang', async () => {
    const seed = pongSeed();
    const mutants = prefixMutants(seed);
    let cases = 0;
    for (const m of mutants) {
      const o = await requestOutcome(m.bytes, m.name);
      withDiagnostics(m.name, m.bytes, m.offset, undefined, () => {
        expect(o.kind).toBe('rejected');
        assertHttpTyped(m.name, m.bytes, (o as { error: unknown }).error, m.offset);
      });
      cases++;
    }
    expect(cases).toBe(mutants.length);
  });

  it('64 pseudo-random bodies end typed', async () => {
    const mutants = randomMutants(batchSeed(), 64, 0x5e9a77);
    let cases = 0;
    for (const m of mutants) {
      const o = await requestOutcome(m.bytes, m.name);
      withDiagnostics(m.name, m.bytes, m.offset, undefined, () => {
        if (o.kind === 'rejected') assertHttpTyped(m.name, m.bytes, o.error, m.offset);
        else if (o.kind === 'resolved') {
          const mut = decode(m.bytes) as Record<string, unknown>;
          expect(mut).not.toEqual(decode(batchSeed()));
        } else {
          throw new Error(`HANG ${m.name}`);
        }
      });
      cases++;
    }
    expect(cases).toBe(mutants.length);
  });

  it('status/content-type mutants map to typed transport errors', async () => {
    const cases: Array<[string, number, string]> = [
      ['401', 401, 'application/msgpack'],
      ['400-html', 400, 'text/html'],
      ['403', 403, 'application/msgpack'],
      ['413', 413, 'application/msgpack'],
      ['415', 415, 'application/msgpack'],
      ['503', 503, 'application/msgpack'],
      ['200-html', 200, 'text/html'],
    ];
    for (const [name, status, contentType] of cases) {
      const body = encodeDbResponse({ kind: 'pong' });
      const o = await requestOutcome(body, name, status, contentType);
      expect(o.kind).toBe('rejected');
      assertHttpTyped(name, body, (o as { error: unknown }).error, 0);
    }
    expect(cases.length).toBe(7);
  });
});
