import type { Platform, Socket } from '../../support/platform.js';
import { ShamirClient } from '../../client/client.js';
import { encode } from '../../protocol/framing.js';
import { decodeDbRequest } from '../../support/wire-dict/root/request.js';
import { encodeDbResponse } from '../../support/wire-dict/root/response.js';
import { decodeRequestEnvelope } from '../../support/wire-dict/adapters/impl/c4d/session-envelope.js';
import { numericResponseEnvelope } from '../../support/wire-dict/__tests__/numeric-envelope.js';

function toAdapterValue(value: unknown): unknown {
  if (Array.isArray(value)) return value.map(toAdapterValue);
  if (value === null || typeof value !== 'object' || value instanceof Uint8Array) return value;
  const entries = Object.entries(value as Record<string, unknown>).map(([key, item]) => ({ key, value: toAdapterValue(item) }));
  return { entries };
}

function toAdapterResponse(response: Record<string, unknown>): { kind: string } & Record<string, unknown> {
  if (response.kind !== 'batch' && response.kind !== 'tx_batch') return response as { kind: string } & Record<string, unknown>;
  const batch = response.response as Record<string, unknown>;
  const results = batch['results'] as Record<string, Record<string, unknown>>;
  const adaptedResults: Record<string, unknown> = {};
  for (const [alias, result] of Object.entries(results)) {
    adaptedResults[alias] = {
      ...(Array.isArray(result['records']) ? { records: result['records'].map(toAdapterValue) } : {}),
      ...('value' in result ? { value: toAdapterValue(result['value']) } : {}),
      ...Object.fromEntries(Object.entries(result).filter(([key]) => key !== 'records' && key !== 'value')),
    };
  }
  return {
    ...response,
    response: { ...batch, id: toAdapterValue(batch['id']), results: adaptedResults },
  } as unknown as { kind: string } & Record<string, unknown>;
}


export async function fixture(requestTimeoutMs = 0, transport: 'browser' | 'ipc' = 'browser'): Promise<{
  client: ShamirClient;
  requests: Record<string, unknown>[];
  nextRequest: () => Promise<Record<string, unknown>>;
  respond: (response: Record<string, unknown>) => void;
  respondNumeric: (response: unknown) => void;
}> {
  let message: (bytes: Uint8Array) => void = () => {};
  let close: (err?: Error) => void = () => {};
  let rid = 0;
  const queue: Record<string, unknown>[] = [];
  const waiters: Array<(request: Record<string, unknown>) => void> = [];
  const requests: Record<string, unknown>[] = [];
  const frame = (body: Uint8Array): Uint8Array => {
    const bytes = new Uint8Array(body.length + 4);
    new DataView(bytes.buffer).setUint32(0, body.length);
    bytes.set(body, 4);
    return bytes;
  };
  const socket: Socket = {
    send: (bytes) => {
      let envelope: ReturnType<typeof decodeRequestEnvelope> | undefined;
      try {
        envelope = decodeRequestEnvelope(bytes.subarray(4));
      } catch {
        // Resume handshake frames are maps, not session request envelopes.
        return;
      }
      if (envelope === undefined) return;
      rid = envelope.requestId ?? 0;
      const request = decodeDbRequest(envelope.req) as Record<string, unknown>;
      requests.push(request);
      const waiter = waiters.shift();
      if (waiter !== undefined) waiter(request); else queue.push(request);
    },
    onMessage: (handler) => {
      message = handler;
      message(frame(encode([new Uint8Array(32), 1n, new Uint8Array(), 0n, 3])));
    },
    onClose: (handler) => { close = handler; },
    close: async () => { close(); },
  };
  const platform: Platform = {
    hmacSha256: () => new Uint8Array(32), sha256: () => new Uint8Array(32),
    randomBytes: (n) => new Uint8Array(n), timingSafeEqual: () => true,
    argon2id: async () => new Uint8Array(32), openSocket: async () => socket,
    ...(transport === 'ipc' ? { openIpcSocket: async () => socket } : {}),
  };
  const client = transport === 'ipc'
    ? await ShamirClient.resumeLocal(platform, {
        addr: 'shamir-test-ipc', ticket: new Uint8Array([1]),
        serverPubKey: new Uint8Array(32), requestTimeoutMs,
      })
    : await ShamirClient.resume(platform, {
        host: 'localhost', port: 9999, ticket: new Uint8Array([1]),
        serverPubKey: new Uint8Array(32), requestTimeoutMs,
      });
  return { client, requests, nextRequest: () => {
    const request = queue.shift();
    return request !== undefined ? Promise.resolve(request)
      : new Promise((resolve) => { waiters.push(resolve); });
  }, respond: (response) => {
    message(frame(numericResponseEnvelope(rid, encodeDbResponse(toAdapterResponse(response)))));
  }, respondNumeric: (response) => {
    // A Uint8Array is an intentionally pre-encoded (possibly malformed)
    // numeric DbResponse body; it bypasses encodeDbResponse, which refuses
    // malformed payload values by design.
    const body = response === null
      ? encode(null)
      : response instanceof Uint8Array
        ? response
        : encodeDbResponse(toAdapterResponse(response as Record<string, unknown>));
    message(frame(numericResponseEnvelope(rid, body)));
  } };
}
