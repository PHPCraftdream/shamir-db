/**
 * Shared strict positional session-envelope codec oracles.
 *
 * Both vector sources are read directly at test time. The requested Rust
 * oracle vector file (`crates/net/shamir-connect/test-vectors/
 * numeric_session_envelopes.json`) and the A1 registry vector file
 * (`crates/query/shamir-query-types/src/wire/tests/wire_dictionary/vectors/
 * numeric_vectors.json`) are compared explicitly. The requested Rust file's
 * request/error rows are stale and malformed: they differ from the canonical
 * bytes pinned by `push_envelope_tests.rs`; the A1 request row also differs
 * from the canonical request while its response/error/push rows match. The
 * Rust test literals are read here to resolve the canonical bytes without
 * modifying any Rust or vector file.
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
const RUST_TESTS_URL = new URL(
  '../../../../../../../net/shamir-connect/src/common/tests/message_tests/push_envelope_tests.rs',
  import.meta.url,
);

const netVectors = JSON.parse(readFileSync(NET_VECTORS_URL, 'utf8')) as readonly VectorRecord[];
const a1Vectors = JSON.parse(readFileSync(A1_VECTORS_URL, 'utf8')) as readonly VectorRecord[];
const rustTests = readFileSync(RUST_TESTS_URL, 'utf8');

function netVector(name: string): VectorRecord {
  const found = netVectors.find((vector) => vector.name === name);
  if (found === undefined) throw new Error(`vector ${name} not found in numeric_session_envelopes.json`);
  return found;
}

function a1Vector(name: string): VectorRecord {
  const found = a1Vectors.find((vector) => vector.name === name);
  if (found === undefined) throw new Error(`vector ${name} not found in numeric_vectors.json`);
  return found;
}

function bytesOf(hex: string): Uint8Array {
  expect(hex.length % 2).toBe(0);
  const out = new Uint8Array(hex.length / 2);
  for (let i = 0; i < out.length; i += 1) {
    out[i] = Number.parseInt(hex.slice(i * 2, i * 2 + 2), 16);
  }
  return out;
}

function hexOf(bytes: Uint8Array): string {
  return Array.from(bytes).map((byte) => byte.toString(16).padStart(2, '0')).join('');
}

/** Resolve one canonical Rust test hex literal by unique prefix and length. */
function rustEnvelopeHex(prefix: string, hexLength: number): string {
  const literals = new Set(
    [...rustTests.matchAll(/"([0-9a-f]+)"/g)].map((match) => match[1]!),
  );
  const hits = [...literals].filter(
    (hex) => hex.startsWith(prefix) && hex.length === hexLength,
  );
  if (hits.length !== 1) {
    throw new Error(`expected exactly one Rust envelope literal ${prefix} (${hexLength} hex chars), got ${hits.length}`);
  }
  return hits[0]!;
}

const CANONICAL = {
  request: rustEnvelopeHex('9400c420', 82),
  response: rustEnvelopeHex('930107c402aabb', 14),
  error: rustEnvelopeHex('9302c0', 38),
  push: rustEnvelopeHex('920383000301010202', 18),
} as const;

const SID = new Uint8Array(32);
const BODY = Uint8Array.of(0xaa, 0xbb);

describe('shared positional session-envelope codec', () => {
  it('four Rust accept vectors round-trip byte-for-byte in both directions', () => {
    const requestHex = CANONICAL.request;
    const request = decodeRequestEnvelope(bytesOf(requestHex));
    expect(request.sessionId).toEqual(SID);
    expect(request.requestId).toBe(7);
    expect(request.req).toEqual(BODY);
    expect(hexOf(encodeRequestEnvelope(request))).toBe(requestHex);

    const responseHex = CANONICAL.response;
    const response = decodeResponseEnvelope(bytesOf(responseHex));
    expect(response.requestId).toBe(7);
    expect(response.res).toEqual(BODY);
    expect(hexOf(encodeResponseEnvelope(response))).toBe(responseHex);

    const errorHex = CANONICAL.error;
    const error = decodeErrorEnvelope(bytesOf(errorHex));
    expect(error.requestId).toBeUndefined();
    expect(error.error).toBe('invalid_request');
    expect(hexOf(encodeErrorEnvelope(error))).toBe(errorHex);

    const pushHex = CANONICAL.push;
    const push = decodePushEnvelope(bytesOf(pushHex));
    expect(push).toEqual({ kind: 'ready', kindId: 3, sub: 1, seq: 2 });
    expect(hexOf(encodePushEnvelope(push))).toBe(pushHex);
  });

  it('reads both vector sources directly and compares them against canonical Rust bytes', () => {
    // A1 matches canonical Rust test bytes for response/error/push, but its
    // 45-byte request row differs from canonical and is refused.
    const a1Request = a1Vector('session-envelope-request').hex;
    expect(a1Request).toHaveLength(90);
    expect(a1Request).not.toBe(CANONICAL.request);
    expect(() => decodeRequestEnvelope(bytesOf(a1Request))).toThrow();
    expect(a1Vector('session-envelope-response').hex).toBe(CANONICAL.response);
    expect(a1Vector('session-envelope-error').hex).toBe(CANONICAL.error);
    expect(a1Vector('session-envelope-push-ready').hex).toBe(CANONICAL.push);

    // The requested Rust vector file matches canonical for response/push.
    const response = netVector('session-envelope-response').hex;
    expect(response).toBe(CANONICAL.response);
    expect(a1Vector('session-envelope-response').hex).toBe(response);
    expect(hexOf(encodeResponseEnvelope(decodeResponseEnvelope(bytesOf(response))))).toBe(response);

    const push = netVector('session-envelope-push-ready').hex;
    expect(push).toBe(CANONICAL.push);
    expect(a1Vector('session-envelope-push-ready').hex).toBe(push);
    expect(hexOf(encodePushEnvelope(decodePushEnvelope(bytesOf(push))))).toBe(push);

    // Its request/error rows are stale and malformed: they differ from the
    // canonical Rust-test bytes (and from each other) and are refused.
    const request = netVector('session-envelope-request').hex;
    const error = netVector('session-envelope-error').hex;
    expect(request).toHaveLength(148);
    expect(request).not.toBe(CANONICAL.request);
    expect(request).not.toBe(a1Request);
    expect(error).not.toBe(CANONICAL.error);
    expect(error).not.toBe(a1Vector('session-envelope-error').hex);
    expect(() => decodeRequestEnvelope(bytesOf(request))).toThrow();
    expect(() => decodeErrorEnvelope(bytesOf(error))).toThrow();
  });

  it('generic decode classifies only by the positional role id', () => {
    expect(decodeSessionEnvelope(bytesOf(CANONICAL.request)).role).toBe(ROLE_REQUEST);
    expect(decodeSessionEnvelope(bytesOf(CANONICAL.response)).role).toBe(ROLE_RESPONSE);
    expect(decodeSessionEnvelope(bytesOf(CANONICAL.error)).role).toBe(ROLE_ERROR);
    expect(decodeSessionEnvelope(bytesOf(CANONICAL.push)).role).toBe(ROLE_PUSH);
  });

  it('refuses named maps where an array is required', () => {
    const named = encode({ sid: SID, rid: 1, req: BODY });
    expect(() => decodeSessionEnvelope(named)).toThrow();
    expect(() => decodeRequestEnvelope(named)).toThrow();
    const namedResponse = encode({ rid: 1, res: BODY });
    expect(() => decodeSessionEnvelope(namedResponse)).toThrow();
    expect(() => decodeResponseEnvelope(namedResponse)).toThrow();
    const namedError = encode({ rid: 1, error: 'boom' });
    expect(() => decodeErrorEnvelope(namedError)).toThrow();
  });

  it('refuses an unknown role id and a wrong role at a specific decoder', () => {
    expect(() => decodeSessionEnvelope(encode([9, 7, BODY]))).toThrow();
    expect(() => decodeSessionEnvelope(encode(['1', 7, BODY]))).toThrow();
    expect(() => decodeResponseEnvelope(bytesOf(CANONICAL.request))).toThrow();
    expect(() => decodeRequestEnvelope(bytesOf(CANONICAL.response))).toThrow();
    expect(() => decodeErrorEnvelope(bytesOf(CANONICAL.response))).toThrow();
    expect(() => decodePushEnvelope(bytesOf(CANONICAL.response))).toThrow();
  });

  it('refuses every wrong arity', () => {
    expect(() => decodeRequestEnvelope(encode([0, SID, 1]))).toThrow();
    expect(() => decodeRequestEnvelope(encode([0, SID, 1, BODY, 0]))).toThrow();
    expect(() => decodeResponseEnvelope(encode([1, 1]))).toThrow();
    expect(() => decodeResponseEnvelope(encode([1, 1, BODY, 0]))).toThrow();
    expect(() => decodeErrorEnvelope(encode([2, 1]))).toThrow();
    expect(() => decodeErrorEnvelope(encode([2, 1, 'e', 0]))).toThrow();
    expect(() => decodePushEnvelope(encode([3]))).toThrow();
    expect(() => decodePushEnvelope(encode([3, { entries: [] }, 0]))).toThrow();
  });

  it('refuses every wrong element type', () => {
    expect(() => decodeRequestEnvelope(encode([0, 'sid', 1, BODY]))).toThrow();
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

  it('refuses trailing bytes and truncated input', () => {
    const response = encodeResponseEnvelope({ requestId: 7, res: BODY });
    expect(() => decodeResponseEnvelope(Uint8Array.from([...response, 0x00]))).toThrow();
    expect(() => decodeSessionEnvelope(Uint8Array.from([...response, 0x01]))).toThrow();
    expect(() => decodeResponseEnvelope(new Uint8Array([0x93, 0x01]))).toThrow();
    expect(() => decodeSessionEnvelope(new Uint8Array())).toThrow();
  });

  it('strict encode refuses invalid rid and push payloads', () => {
    expect(() => encodeRequestEnvelope({ sessionId: SID, requestId: -1, req: BODY })).toThrow();
    expect(() => encodeRequestEnvelope({ sessionId: SID, requestId: 0x1_0000_0000, req: BODY })).toThrow();
    expect(() => encodeRequestEnvelope({ sessionId: 'sid' as unknown as Uint8Array, requestId: 1, req: BODY })).toThrow();
    expect(() => encodePushEnvelope({ kind: 'event', kindId: 0, sub: 1, seq: 2 })).toThrow();
    expect(() => encodePushEnvelope({ kind: 'closed', kindId: 4, sub: 1, seq: 2, data: BODY })).toThrow();
  });
});
