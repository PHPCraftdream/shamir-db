/**
 * Shared strict positional session-envelope codec oracles.
 * Both corrected vector sources are read directly at test time.
 */

import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import { encode } from '../../../protocol/framing.js';
import {
  decodeErrorEnvelope,
  decodePushEnvelope,
  decodeRequestEnvelope,
  decodeResponseEnvelope,
  decodeSessionEnvelope,
  encodeErrorEnvelope,
  encodePushEnvelope,
  encodeRequestEnvelope,
  encodeResponseEnvelope,
  ROLE_ERROR,
  ROLE_PUSH,
  ROLE_REQUEST,
  ROLE_RESPONSE,
} from '../adapters/impl/c4d/session-envelope.js';

interface VectorRecord {
  readonly name: string;
  readonly kind: 'accept' | 'reject';
  readonly hex: string;
}

const NET_VECTORS_URL = new URL(
  '../../../../../../../net/shamir-connect/test-vectors/numeric_session_envelopes.json',
  import.meta.url,
);
const A1_VECTORS_URL = new URL(
  '../../../../../../../query/shamir-query-types/src/wire/tests/wire_dictionary/vectors/numeric_vectors.json',
  import.meta.url,
);
const netVectors = JSON.parse(readFileSync(NET_VECTORS_URL, 'utf8')) as readonly VectorRecord[];
const a1Vectors = JSON.parse(readFileSync(A1_VECTORS_URL, 'utf8')) as readonly VectorRecord[];
const vectorNames = [
  'session-envelope-request',
  'session-envelope-response',
  'session-envelope-error',
  'session-envelope-push-ready',
] as const;

function bytesOf(hex: string): Uint8Array {
  expect(hex.length % 2).toBe(0);
  const out = new Uint8Array(hex.length / 2);
  for (let i = 0; i < out.length; i += 1) out[i] = Number.parseInt(hex.slice(i * 2, i * 2 + 2), 16);
  return out;
}

function hexOf(bytes: Uint8Array): string {
  return Array.from(bytes).map((byte) => byte.toString(16).padStart(2, '0')).join('');
}

function vectorHex(vectors: readonly VectorRecord[], name: string, source: string): string {
  const found = vectors.find((vector) => vector.name === name);
  if (found === undefined) throw new Error(`vector ${name} not found in ${source}`);
  return found.hex;
}

const SID = new Uint8Array(32);
const BODY = Uint8Array.of(0xaa, 0xbb);
const expected = {
  'session-envelope-request': { role: 'request', fields: { sessionId: SID, requestId: 7, req: BODY } },
  'session-envelope-response': { role: 'response', fields: { requestId: 7, res: BODY } },
  'session-envelope-error': { role: 'error', fields: { error: 'invalid_request' } },
  'session-envelope-push-ready': { role: 'push-ready', fields: { kind: 'ready', kindId: 3, sub: 1, seq: 2 } },
} as const;

describe('shared positional session-envelope codec', () => {
  it('encodes and decodes every shared vector from both sources byte-for-byte', () => {
    for (const name of vectorNames) {
      const netHex = vectorHex(netVectors, name, 'numeric_session_envelopes.json');
      const a1Hex = vectorHex(a1Vectors, name, 'numeric_vectors.json');
      expect(netHex).toBe(a1Hex);
      const vectorBytes = bytesOf(netHex);
      const item = expected[name];
      let encoded: Uint8Array;
      if (item.role === 'request') {
        encoded = encodeRequestEnvelope(item.fields);
        const decoded = decodeRequestEnvelope(vectorBytes);
        expect(decoded).toEqual(item.fields);
        expect(hexOf(encodeRequestEnvelope(decoded))).toBe(netHex);
      } else if (item.role === 'response') {
        encoded = encodeResponseEnvelope(item.fields);
        const decoded = decodeResponseEnvelope(vectorBytes);
        expect(decoded).toEqual(item.fields);
        expect(hexOf(encodeResponseEnvelope(decoded))).toBe(netHex);
      } else if (item.role === 'error') {
        encoded = encodeErrorEnvelope(item.fields);
        const decoded = decodeErrorEnvelope(vectorBytes);
        expect(decoded).toEqual(item.fields);
        expect(hexOf(encodeErrorEnvelope(decoded))).toBe(netHex);
      } else {
        encoded = encodePushEnvelope(item.fields);
        const decoded = decodePushEnvelope(vectorBytes);
        expect(decoded).toEqual(item.fields);
        expect(hexOf(encodePushEnvelope(decoded))).toBe(netHex);
      }
      expect(hexOf(encoded)).toBe(netHex);
      expect(hexOf(encoded)).toBe(a1Hex);
      expect(hexOf(encoded)).toBe(hexOf(vectorBytes));
    }
  });

  it('generic decode classifies only by the positional role id', () => {
    for (const name of vectorNames) {
      const bytes = bytesOf(vectorHex(netVectors, name, 'numeric_session_envelopes.json'));
      const role = name.endsWith('request') ? ROLE_REQUEST : name.endsWith('response') ? ROLE_RESPONSE : name.endsWith('error') ? ROLE_ERROR : ROLE_PUSH;
      expect(decodeSessionEnvelope(bytes).role).toBe(role);
    }
  });

  it('refuses named maps where an array is required', () => {
    const named = encode({ sid: SID, rid: 1, req: BODY });
    expect(() => decodeSessionEnvelope(named)).toThrow();
    expect(() => decodeRequestEnvelope(named)).toThrow();
    const namedResponse = encode({ rid: 1, res: BODY });
    expect(() => decodeSessionEnvelope(namedResponse)).toThrow();
    expect(() => decodeResponseEnvelope(namedResponse)).toThrow();
    expect(() => decodeErrorEnvelope(encode({ rid: 1, error: 'boom' }))).toThrow();
  });

  it('refuses unknown roles, wrong roles, wrong arities, and wrong element types', () => {
    expect(() => decodeSessionEnvelope(encode([9, 7, BODY]))).toThrow();
    expect(() => decodeSessionEnvelope(encode(['1', 7, BODY]))).toThrow();
    expect(() => decodeResponseEnvelope(bytesOf(vectorHex(netVectors, vectorNames[0]!, 'numeric_session_envelopes.json')))).toThrow();
    expect(() => decodeRequestEnvelope(bytesOf(vectorHex(netVectors, vectorNames[1]!, 'numeric_session_envelopes.json')))).toThrow();
    expect(() => decodeErrorEnvelope(bytesOf(vectorHex(netVectors, vectorNames[1]!, 'numeric_session_envelopes.json')))).toThrow();
    expect(() => decodePushEnvelope(bytesOf(vectorHex(netVectors, vectorNames[1]!, 'numeric_session_envelopes.json')))).toThrow();
    expect(() => decodeRequestEnvelope(encode([0, SID, 1, BODY, 0]))).toThrow();
    expect(() => decodeResponseEnvelope(encode([1, 1]))).toThrow();
    expect(() => decodeResponseEnvelope(encode([1, 1, BODY, 0]))).toThrow();
    expect(() => decodeErrorEnvelope(encode([2, 1]))).toThrow();
    expect(() => decodeErrorEnvelope(encode([2, 1, 'e', 0]))).toThrow();
    expect(() => decodePushEnvelope(encode([3]))).toThrow();
    expect(() => decodePushEnvelope(encode([3, { entries: [] }, 0]))).toThrow();
    expect(() => decodeRequestEnvelope(encode([0, SID, '1', BODY]))).toThrow();
    expect(() => decodeRequestEnvelope(encode([0, SID, -1, BODY]))).toThrow();
    expect(() => decodeRequestEnvelope(encode([0, SID, 0x1_0000_0000, BODY]))).toThrow();
    expect(() => decodeRequestEnvelope(encode([0, SID, 1, 'req']))).toThrow();
    expect(() => decodeResponseEnvelope(encode([1, 1, null]))).toThrow();
    expect(() => decodeResponseEnvelope(encode([1, 1, 'res']))).toThrow();
    expect(() => decodeResponseEnvelope(encode([1, '1', BODY]))).toThrow();
    expect(() => decodeErrorEnvelope(encode([2, 1, 42]))).toThrow();
    expect(() => decodeErrorEnvelope(encode([2, '1', 'e']))).toThrow();
    expect(() => decodePushEnvelope(encode([3, []]))).toThrow();
    expect(() => decodePushEnvelope(encode([3, { entries: [{ key: 0, value: 99 }] }]))).toThrow();
  });

  it('refuses invalid values during strict encoding', () => {
    expect(() => encodeRequestEnvelope({ sessionId: SID, requestId: -1, req: BODY })).toThrow();
    expect(() => encodeRequestEnvelope({ sessionId: SID, requestId: 0x1_0000_0000, req: BODY })).toThrow();
    expect(() => encodeRequestEnvelope({ sessionId: 'sid' as unknown as Uint8Array, req: BODY })).toThrow();
    expect(() => encodePushEnvelope({ kind: 'event', sub: 1, seq: 2 } as never)).toThrow();
    expect(() => encodePushEnvelope({ kind: 'ready', sub: 1, seq: 2, data: BODY } as never)).toThrow();
  });

  it('refuses truncated generic and response envelopes', () => {
    const response = bytesOf(vectorHex(netVectors, 'session-envelope-response', 'numeric_session_envelopes.json'));
    const truncated = response.subarray(0, response.length - 1);
    expect(() => decodeSessionEnvelope(new Uint8Array())).toThrow();
    expect(() => decodeSessionEnvelope(truncated)).toThrow();
    expect(() => decodeResponseEnvelope(truncated)).toThrow();
  });

  it('refuses a trailing-byte mutation of every canonical role row', () => {
    for (const name of vectorNames) {
      const canonical = bytesOf(vectorHex(netVectors, name, 'numeric_session_envelopes.json'));
      const mutated = Uint8Array.from([...canonical, 0]);
      expect(() => decodeSessionEnvelope(mutated)).toThrow();
      if (name.endsWith('request')) expect(() => decodeRequestEnvelope(mutated)).toThrow();
      else if (name.endsWith('response')) expect(() => decodeResponseEnvelope(mutated)).toThrow();
      else if (name.endsWith('error')) expect(() => decodeErrorEnvelope(mutated)).toThrow();
      else expect(() => decodePushEnvelope(mutated)).toThrow();
    }
  });
});
