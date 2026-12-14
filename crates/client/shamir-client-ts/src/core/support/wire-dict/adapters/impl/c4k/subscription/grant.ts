/**
 * The slot-qualified subscription grant union (tags 9/10) — strict byte
 * readers and the canonical writer (task #2030, lane 3).
 *
 * Wire rule (report 451 §2, frozen by the lane-1 Rust oracles
 * `crates/query/shamir-query-types/src/ops/subscription_wire/tests/`):
 * a one-entry map `{tag: payload}` at the designated result-value slot
 * ONLY — tag 9 `SubscribeGrant` `{0: subscription_grant:true,
 * 1: sources_count:u64, 2?: sub:u64, 3?: error:str}` and tag 10
 * `UnsubscribeGrant` `{0: unsubscribe_grant:true, 1: sub_id:u64}`.
 * Field ids ride plain derived struct maps: unsigned keys in any legal
 * width, duplicates refused, unknown field refused (strict DTO), no
 * shortest-form requirement on input, trailing bytes refused.
 * A wider unsigned marker (e.g. `cc 00`) is ACCEPTED; a string-keyed
 * named grant lookalike, row data `{sub:7}` and tag 3 (forbidden reply
 * id) are all refused. Ids keep their original unsigned width: safe
 * number or bigint, never a lossy `Number` projection or the legacy
 * `as i64` cast.
 */

import { WireStrictError } from '../../../../primitives/errors.js';
import { StrictReader } from '../../../../primitives/reader.js';
import { WireWriter } from '../../../../primitives/writer.js';
import { normalizeSubId, normalizeU64, type SubId } from './ids.js';

/** Result-value slot tag of `SubscribeGrant`. */
export const SUBSCRIBE_GRANT_TAG = 9;
/** Result-value slot tag of `UnsubscribeGrant`. */
export const UNSUBSCRIBE_GRANT_TAG = 10;

const U64_MAX = 0xffff_ffff_ffff_ffffn;

/** Field ids of the `SubscribeGrant` payload (declaration order). */
const GRANT_MARKER = 0;
const GRANT_SOURCES_COUNT = 1;
const GRANT_SUB = 2;
const GRANT_ERROR = 3;

/** Field ids of the `UnsubscribeGrant` payload (declaration order). */
const UNSUB_MARKER = 0;
const UNSUB_SUB_ID = 1;

function decodeError(message: string): WireStrictError {
  return new WireStrictError('decode', `subscription grant: ${message}`);
}

function readU64Field(reader: StrictReader, what: string): bigint {
  const marker = reader.peekByte();
  if (marker === undefined || marker === 0xc0 || marker === 0xc2 || marker === 0xc3) {
    // A present nil/bool at a numeric field is a refusal, never a default.
    throw decodeError(`${what} must be an unsigned integer`);
  }
  const value = reader.readU64();
  if (value > U64_MAX) throw decodeError(`${what} exceeds u64`);
  return value;
}

/** Typed subscribe grant: marker true, sources count, optional id, optional refusal. */
export interface SubscribeGrant {
  readonly subscriptionGrant: true;
  readonly sourcesCount: bigint;
  readonly sub?: SubId;
  readonly error?: string;
}

/** Typed unsubscribe grant: marker true plus the ORIGINAL unsigned id. */
export interface UnsubscribeGrant {
  readonly unsubscribeGrant: true;
  readonly subId: SubId;
}

/** The grant union at a designated value slot. */
export type SubscriptionResultValue =
  | { readonly tag: typeof SUBSCRIBE_GRANT_TAG; readonly grant: SubscribeGrant }
  | { readonly tag: typeof UNSUBSCRIBE_GRANT_TAG; readonly grant: UnsubscribeGrant };

/**
 * Read the payload map entry by entry (id, then its value) in wire
 * order; duplicates and unknown ids refused. Returns the parsed value
 * of every field id exactly once.
 */
function readPayloadEntries(
  reader: StrictReader,
  readField: (id: number) => unknown,
  maxId: number,
  what: string,
): Map<number, unknown> {
  const count = reader.readMapHeader();
  const fields = new Map<number, unknown>();
  for (let i = 0; i < count; i += 1) {
    const raw = reader.readIdentifier(`${what} field id`);
    if (typeof raw !== 'number' || raw < 0 || raw > maxId) {
      throw decodeError(`${what} has no field id ${raw}`);
    }
    if (fields.has(raw)) throw decodeError(`duplicate ${what} field id ${raw}`);
    fields.set(raw, readField(raw));
  }
  return fields;
}

/**
 * Strict decode of the grant union from one complete value-slot byte
 * span. Refuses everything the lane-1 refusal oracle refuses: wrong
 * tag, tag 3/record-only ids, two union entries, named lookalikes,
 * false marker, `sub` + `error` together, missing marker, signed or
 * imprecise ids, trailing bytes.
 */
export function decodeGrant(bytes: Uint8Array): SubscriptionResultValue {
  const reader = new StrictReader(bytes);
  const value = decodeGrantReader(reader);
  reader.finish();
  return value;
}

/** Reader-positioned grant decode (for the slot-aware batch readers). */
export function decodeGrantReader(reader: StrictReader): SubscriptionResultValue {
  const count = reader.readMapHeader();
  if (count !== 1) {
    throw decodeError(`grant union must be a one-entry map, got ${count} entries`);
  }
  const tag = reader.readIdentifier('grant union tag');
  if (typeof tag !== 'number') {
    throw decodeError(`grant union tag ${tag} exceeds the declared tag space`);
  }
  if (tag !== SUBSCRIBE_GRANT_TAG && tag !== UNSUBSCRIBE_GRANT_TAG) {
    throw decodeError(`${tag} is not a subscription grant tag`);
  }
  if (tag === SUBSCRIBE_GRANT_TAG) {
    const fields = readPayloadEntries(reader, (id) => {
      if (id === GRANT_MARKER) return reader.readBool();
      if (id === GRANT_SOURCES_COUNT) return readU64Field(reader, 'sources_count');
      if (id === GRANT_SUB) return readU64Field(reader, 'sub');
      return reader.readStr();
    }, GRANT_ERROR, 'SubscribeGrant');
    if (!fields.has(GRANT_MARKER)) throw decodeError('SubscribeGrant requires field 0 (marker)');
    if (fields.has(GRANT_SUB) && fields.has(GRANT_ERROR)) {
      throw decodeError('SubscribeGrant must not carry both sub and error');
    }
    if (!fields.has(GRANT_SOURCES_COUNT)) {
      throw decodeError('SubscribeGrant requires field 1 (sources_count)');
    }
    if (fields.get(GRANT_MARKER) !== true) {
      throw decodeError('subscription_grant must be true');
    }
    const sourcesCount = fields.get(GRANT_SOURCES_COUNT) as bigint;
    const rawSub = fields.get(GRANT_SUB);
    const error = fields.get(GRANT_ERROR) as string | undefined;
    const sub = rawSub !== undefined ? normalizeU64(rawSub as bigint) : undefined;
    return {
      tag,
      grant: {
        subscriptionGrant: true,
        sourcesCount,
        ...(sub !== undefined ? { sub } : {}),
        ...(error !== undefined ? { error } : {}),
      },
    };
  }
  const fields = readPayloadEntries(reader, (id) => {
    if (id === UNSUB_MARKER) return reader.readBool();
    return readU64Field(reader, 'sub_id');
  }, UNSUB_SUB_ID, 'UnsubscribeGrant');
  if (fields.get(UNSUB_MARKER) !== true) throw decodeError('unsubscribe_grant must be true');
  const rawId = fields.get(UNSUB_SUB_ID);
  if (rawId === undefined) throw decodeError('UnsubscribeGrant requires field 1 (sub_id)');
  const subId = normalizeU64(rawId as bigint);
  return { tag, grant: { unsubscribeGrant: true, subId } };
}

/** Canonical encode (shortest unsigned forms, absent optionals omitted). */
export function encodeGrant(value: SubscriptionResultValue): Uint8Array {
  const writer = new WireWriter();
  if (value.tag === SUBSCRIBE_GRANT_TAG) {
    const g = value.grant;
    let emitted = 2;
    if (g.sub !== undefined) emitted += 1;
    if (g.error !== undefined) emitted += 1;
    writer.writeMapHeader(1);
    writer.writeUnsigned(SUBSCRIBE_GRANT_TAG);
    writer.writeMapHeader(emitted);
    writer.writeUnsigned(GRANT_MARKER);
    writer.writeBool(true);
    writer.writeUnsigned(GRANT_SOURCES_COUNT);
    writer.writeUnsigned(g.sourcesCount);
    if (g.sub !== undefined) {
      writer.writeUnsigned(GRANT_SUB);
      writer.writeUnsigned(g.sub);
    }
    if (g.error !== undefined) {
      writer.writeUnsigned(GRANT_ERROR);
      writer.writeStr(g.error);
    }
  } else {
    writer.writeMapHeader(1);
    writer.writeUnsigned(UNSUBSCRIBE_GRANT_TAG);
    writer.writeMapHeader(2);
    writer.writeUnsigned(UNSUB_MARKER);
    writer.writeBool(true);
    writer.writeUnsigned(UNSUB_SUB_ID);
    writer.writeUnsigned(value.grant.subId);
  }
  return writer.finish();
}

// ── named legacy projection (today's only live profile) ────────────────────

/**
 * Strictly classify a GENERICALLY decoded named `QueryResult.value` as the
 * legacy named grant map `{subscription_grant:true, sources_count,
 * sub?, error?}` — today's only live wire shape (named profile, numeric
 * emission OFF). Returns `undefined` for anything else, including the
 * data lookalikes the report forbids registering: row data `{sub:7}`,
 * `{"0":…}`, `{}` and grant unions in ordinary data are never grants.
 *
 * `sub` keeps its exact u64 width: a safe number or a bigint, never a
 * rounded `Number`.
 */
export function namedGrantFromValue(value: unknown):
  | { grant: 'subscribe'; sourcesCount: SubId; sub?: SubId; error?: string }
  | undefined {
  if (value === null || typeof value !== 'object' || Array.isArray(value) || value instanceof Uint8Array) {
    return undefined;
  }
  const record = value as Record<string, unknown>;
  const keys = Object.keys(record).sort().join(',');
  const markerAndCount = 'sources_count,subscription_grant';
  const withSub = 'sources_count,sub,subscription_grant';
  const withError = 'error,sources_count,subscription_grant';
  if (keys !== markerAndCount && keys !== withSub && keys !== withError) return undefined;
  if (record['subscription_grant'] !== true) return undefined;
  if ('error' in record && 'sub' in record) return undefined;
  const sources = record['sources_count'];
  if (typeof sources !== 'number' && typeof sources !== 'bigint') return undefined;
  if (typeof sources === 'number' && (!Number.isSafeInteger(sources) || sources < 0)) return undefined;
  let sub: SubId | undefined;
  if ('sub' in record) {
    const raw = record['sub'];
    if (typeof raw === 'number' ? Number.isSafeInteger(raw) && raw >= 0 : typeof raw === 'bigint' && raw >= 0n) {
      sub = normalizeSubId(raw as SubId);
    } else {
      return undefined;
    }
  }
  let error: string | undefined;
  if ('error' in record) {
    if (typeof record['error'] !== 'string') return undefined;
    error = record['error'];
  }
  return { grant: 'subscribe', sourcesCount: sources, ...(sub !== undefined ? { sub } : {}), ...(error !== undefined ? { error } : {}) };
}
