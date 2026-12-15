/**
 * Shared strict positional session-envelope codec.
 *
 * Mirrors `crates/net/shamir-connect/src/common/messages/envelope.rs`:
 * after `auth_ok` every ordinary OQL/DDL frame is a positional MessagePack
 * array whose first element is the role id:
 *
 *   request:  [0, bin sid, rid: nil | uint32, bin req]
 *   response: [1, rid: nil | uint32, bin res]
 *   error:    [2, rid: nil | uint32, str error]
 *   push:     [3, <numeric SubscriptionPush map>]
 *
 * Maps, wrong role ids, wrong arity, wrong element types and trailing
 * bytes are refused. `req` and `res` stay opaque bin bytes. SCRAM/resume
 * handshake frames and the token binding frame are NOT session envelopes.
 */

import { WireStrictError } from '../../../primitives/errors.js';
import { StrictReader } from '../../../primitives/reader.js';
import { WireWriter } from '../../../primitives/writer.js';
import {
  decodePushReader,
  encodePush,
  type SubscriptionPush,
} from '../c4k/subscription/push.js';

/** Role id of a request envelope. */
export const ROLE_REQUEST = 0 as const;
/** Role id of a response envelope. */
export const ROLE_RESPONSE = 1 as const;
/** Role id of an error envelope. */
export const ROLE_ERROR = 2 as const;
/** Role id of a push envelope. */
export const ROLE_PUSH = 3 as const;

/** The four pinned session-envelope role ids. */
export type EnvelopeRole =
  | typeof ROLE_REQUEST
  | typeof ROLE_RESPONSE
  | typeof ROLE_ERROR
  | typeof ROLE_PUSH;

/** One decoded client -> server request envelope. */
export interface RequestEnvelope {
  readonly sessionId: Uint8Array;
  readonly requestId?: number;
  readonly req: Uint8Array;
}

/** One decoded server -> client success envelope. */
export interface ResponseEnvelope {
  readonly requestId?: number;
  readonly res: Uint8Array;
}

/** One decoded server -> client error envelope. */
export interface ErrorEnvelope {
  readonly requestId?: number;
  readonly error: string;
}

/** One decoded server -> client push envelope. */
export interface PushEnvelope {
  readonly push: SubscriptionPush;
}

/** One decoded session envelope discriminated by its role id. */
export type SessionEnvelope =
  | (RequestEnvelope & { readonly role: typeof ROLE_REQUEST })
  | (ResponseEnvelope & { readonly role: typeof ROLE_RESPONSE })
  | (ErrorEnvelope & { readonly role: typeof ROLE_ERROR })
  | (PushEnvelope & { readonly role: typeof ROLE_PUSH });

const U32_MAX = 0xffff_ffff;
const U32_MAX_BIGINT = 0xffff_ffffn;

function decodeError(message: string): never {
  throw new WireStrictError('decode', `session envelope: ${message}`);
}

function requireBytes(value: unknown, what: string): Uint8Array {
  if (!(value instanceof Uint8Array)) {
    throw new TypeError(`session envelope: ${what} must be bin bytes`);
  }
  return value;
}

function requireString(value: unknown, what: string): string {
  if (typeof value !== 'string') {
    throw new TypeError(`session envelope: ${what} must be a string`);
  }
  return value;
}

function writeRequestId(writer: WireWriter, requestId: number | null | undefined): void {
  if (requestId === undefined || requestId === null) {
    writer.writeNil();
    return;
  }
  if (!Number.isSafeInteger(requestId) || requestId < 0 || requestId > U32_MAX) {
    throw new RangeError('session envelope: rid must be an unsigned 32-bit integer');
  }
  writer.writeUnsigned(requestId);
}

function readRequestId(reader: StrictReader): number | undefined {
  const marker = reader.peekByte();
  if (marker === undefined) decodeError('missing rid');
  if (marker === 0xc0) {
    reader.readNil();
    return undefined;
  }
  const value = reader.readU64();
  if (value > U32_MAX_BIGINT) decodeError('invalid rid');
  return Number(value);
}

function readRole(reader: StrictReader): EnvelopeRole {
  if (reader.peekByte() === undefined) decodeError('missing role');
  const role = reader.readIdentifier('session envelope role');
  if (role === ROLE_REQUEST || role === ROLE_RESPONSE || role === ROLE_ERROR || role === ROLE_PUSH) {
    return role;
  }
  return decodeError(`unknown role ${String(role)}`);
}

function validatePush(push: SubscriptionPush): void {
  if (push === null || typeof push !== 'object') {
    throw new TypeError('session envelope: push payload must be a SubscriptionPush');
  }
  if (!['event', 'gap', 'slow_consumer', 'ready', 'closed'].includes(push.kind)) {
    throw new TypeError(`session envelope: unknown push kind ${String(push.kind)}`);
  }
  if (push.data !== undefined && !(push.data instanceof Uint8Array)) {
    throw new TypeError('session envelope: push data must be bin bytes');
  }
  if (push.kind === 'event') {
    if (push.data === undefined) {
      throw new TypeError('session envelope: Event push requires the data bin');
    }
    if (push.gapAt !== undefined) {
      throw new TypeError('session envelope: Event push carries no gap position');
    }
  } else if (push.kind === 'gap') {
    if (push.data !== undefined) {
      throw new TypeError('session envelope: Gap push carries no data bin');
    }
  } else if (push.data !== undefined || push.gapAt !== undefined) {
    throw new TypeError('session envelope: control pushes carry neither data nor a gap position');
  }
}

/** Encode a request envelope as `[0, sid, rid, req]`. */
export function encodeRequestEnvelope(envelope: {
  readonly sessionId: Uint8Array;
  readonly requestId?: number | null;
  readonly req: Uint8Array;
}): Uint8Array {
  const writer = new WireWriter();
  writer.writeArrayHeader(4);
  writer.writeUnsigned(ROLE_REQUEST);
  writer.writeBin(requireBytes(envelope.sessionId, 'sid'));
  writeRequestId(writer, envelope.requestId);
  writer.writeBin(requireBytes(envelope.req, 'req'));
  return writer.finish();
}

/** Decode one strict request envelope. */
export function decodeRequestEnvelope(bytes: Uint8Array): RequestEnvelope {
  return requestFields(decodeSessionEnvelope(bytes));
}

/** Encode a response envelope as `[1, rid, res]`. */
export function encodeResponseEnvelope(envelope: {
  readonly requestId?: number | null;
  readonly res: Uint8Array;
}): Uint8Array {
  const writer = new WireWriter();
  writer.writeArrayHeader(3);
  writer.writeUnsigned(ROLE_RESPONSE);
  writeRequestId(writer, envelope.requestId);
  writer.writeBin(requireBytes(envelope.res, 'res'));
  return writer.finish();
}

/** Decode one strict response envelope. */
export function decodeResponseEnvelope(bytes: Uint8Array): ResponseEnvelope {
  const envelope = decodeSessionEnvelope(bytes);
  if (envelope.role !== ROLE_RESPONSE) decodeError('wrong role');
  return envelope.requestId === undefined
    ? { res: envelope.res }
    : { requestId: envelope.requestId, res: envelope.res };
}

/** Encode an error envelope as `[2, rid, error]`. */
export function encodeErrorEnvelope(envelope: {
  readonly requestId?: number | null;
  readonly error: string;
}): Uint8Array {
  const writer = new WireWriter();
  writer.writeArrayHeader(3);
  writer.writeUnsigned(ROLE_ERROR);
  writeRequestId(writer, envelope.requestId);
  writer.writeStr(requireString(envelope.error, 'error'));
  return writer.finish();
}

/** Decode one strict error envelope. */
export function decodeErrorEnvelope(bytes: Uint8Array): ErrorEnvelope {
  const envelope = decodeSessionEnvelope(bytes);
  if (envelope.role !== ROLE_ERROR) decodeError('wrong role');
  return envelope.requestId === undefined
    ? { error: envelope.error }
    : { requestId: envelope.requestId, error: envelope.error };
}

/** Encode a push envelope as `[3, <numeric SubscriptionPush map>]`. */
export function encodePushEnvelope(push: SubscriptionPush): Uint8Array {
  validatePush(push);
  const payload = encodePush(push);
  const out = new Uint8Array(2 + payload.length);
  out[0] = 0x92;
  out[1] = ROLE_PUSH;
  out.set(payload, 2);
  return out;
}

/** Decode one strict push envelope. */
export function decodePushEnvelope(bytes: Uint8Array): SubscriptionPush {
  const envelope = decodeSessionEnvelope(bytes);
  if (envelope.role !== ROLE_PUSH) decodeError('wrong role');
  return envelope.push;
}

/** Decode any one of the four strict positional session envelopes. */
export function decodeSessionEnvelope(bytes: Uint8Array): SessionEnvelope {
  const reader = new StrictReader(bytes);
  const count = reader.readArrayHeader();
  const role = readRole(reader);
  let envelope: SessionEnvelope;
  switch (role) {
    case ROLE_REQUEST:
      if (count !== 4) decodeError('invalid request array');
      envelope = {
        role,
        sessionId: reader.readBin(),
        requestId: readRequestId(reader),
        req: reader.readBin(),
      };
      break;
    case ROLE_RESPONSE:
      if (count !== 3) decodeError('invalid response array');
      envelope = {
        role,
        requestId: readRequestId(reader),
        res: reader.readBin(),
      };
      break;
    case ROLE_ERROR:
      if (count !== 3) decodeError('invalid error array');
      envelope = {
        role,
        requestId: readRequestId(reader),
        error: reader.readStr(),
      };
      break;
    case ROLE_PUSH:
      if (count !== 2) decodeError('invalid push array');
      envelope = { role, push: decodePushReader(reader) };
      break;
    default:
      return decodeError(`unknown role ${String(role)}`);
  }
  reader.finish();
  return envelope;
}

function requestFields(envelope: SessionEnvelope): RequestEnvelope {
  if (envelope.role !== ROLE_REQUEST) decodeError('wrong role');
  return envelope.requestId === undefined
    ? { sessionId: envelope.sessionId, req: envelope.req }
    : { sessionId: envelope.sessionId, requestId: envelope.requestId, req: envelope.req };
}
