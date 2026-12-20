/**
 * Public-path numeric dial tests (task #470): both public TypeScript
 * clients driven with a fake socket — no live server. Every grant,
 * refusal and unsubscribe echo is read BY NAME from the shared lane-1
 * Rust vectors (`numeric_vectors.json`, the same file the Rust
 * `vector_tests.rs` asserts); only the structural Batch/QueryResult
 * carriers are composed programmatically around them.
 *
 * Each test names the OLD behavior it fails: before the numeric dial the
 * public clients could not originate a numeric request at all (named
 * bytes only), a numeric reply hit the generic decode's string-`kind`
 * guard, `runLive` counted grants only against an expectation derived
 * AFTER the send (so a lookalike at a non-subscription alias was not
 * excluded), ids lost their exact u64 width, and a legacy named grant of
 * a default-off server was silently accepted as a grant-shaped value.
 * default_named_request_bytes_unchanged is retained only as a legacy register marker.
 */

import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import type { Socket, Platform } from '../../core/support/platform.js';
import { encode } from '../../core/protocol/framing.js';
import { WsFramer } from '../../core/protocol/framing.js';
import { ShamirClient } from '../../core/client/client.js';
import { StrictReader, type WireValue } from '../../core/support/wire-dict/primitives/reader.js';
import { WireWriter } from '../../core/support/wire-dict/primitives/writer.js';
import { decodeDbRequest } from '../../core/support/wire-dict/root/request.js';
import { decodeDbResponse } from '../../core/support/wire-dict/root/response.js';
import { ApiToken } from '../../entry/api-token.js';
import { encodeTokenPayload } from '../../core/protocol/token/ws.js';
import { decodeRequestEnvelope } from '../../core/support/wire-dict/adapters/impl/c4d/session-envelope.js';
import {
  mockSessionEnvelope,
  numericResponseEnvelope,
} from '../../core/support/wire-dict/__tests__/numeric-envelope.js';
import { createTokenWsClient } from '../../entry/ws/token-ws-client.js';
import { TokenTransportError } from '../../core/protocol/token/errors.js';
import type { TokenSocket, TokenSocketCloseEvent, TokenPlatform } from '../../platform/token/types.js';
import type { TokenLiveResult } from '../../entry/token-db.js';
import { Batch } from '../../core/builders/write/batch.js';
import { subscribe, unsubscribeOp } from '../../core/builders/stream/subscribe.js';
import { Query } from '../../core/builders/read/query.js';
import { filter } from '../../core/builders/read/filter.js';
import { insert, update, upsert, del } from '../../core/builders/write/write.js';
import { DictionaryCache, type DictionarySnapshot } from '../../core/support/dictionary/dictionary-cache.js';
import { BATCH_OP_DISCRIMINATOR_KEYS, numericRequestForm } from '../../core/support/wire-dict/adapters/impl/c4k/subscription/grant-dial.js';
import { encodeDbRequest } from '../../core/support/wire-dict/root/request.js';

// ─── shared vectors ──────────────────────────────────────────────────────────

const hex = (s: string): Uint8Array =>
  Uint8Array.from((s.match(/../g) as string[]).map((h) => parseInt(h, 16)));

interface VectorRecord { readonly name: string; readonly kind: 'accept' | 'reject'; readonly hex: string; }

const vectors = JSON.parse(readFileSync(new URL(
  '../../../../../query/shamir-query-types/src/wire/tests/wire_dictionary/vectors/numeric_vectors.json',
  import.meta.url,
), 'utf8')) as readonly VectorRecord[];

function vectorHex(name: string): string {
  const found = vectors.find((v) => v.name === name);
  if (found === undefined) throw new Error(`vector ${name} not found`);
  return found.hex;
}

/** A shared vector parsed into the generic integer-keyed wire value. */
function vectorValue(name: string): WireValue {
  return new StrictReader(hex(vectorHex(name))).readValue();
}

function bytesOfValue(value: WireValue): Uint8Array {
  const writer = new WireWriter();
  writer.writeValue(value);
  return writer.finish();
}

// ─── numeric reply composition (Rust wire contract {3:{0:BatchResponse}}) ────

/** Numeric QueryResult carrier: records [], `value` = the given value. */
function resultSlot(value: WireValue): WireValue {
  return { entries: [{ key: 1, value: [] }, { key: 4, value }] };
}

/** Numeric QueryResult carrier whose `records` are the given row trees. */
function rowSlot(records: WireValue[]): WireValue {
  return { entries: [{ key: 1, value: records }] };
}

/** Numeric BatchResponse body: id 1, results, plan [], time 5.
 * The results map keys are NUMERIC OpSlot u64s on the wire (Rust
 * `BatchResponse.results`: `TMap<OpSlot, QueryResult>`), so a decimal
 * fixture key is written as an unsigned integer, never a string. */
function batchBody(results: Record<string, WireValue>): WireValue {
  const slotKey = (key: string): number | string => (/^\d+$/.test(key) ? Number(key) : key);
  return {
    entries: [
      { key: 0, value: 1 },
      { key: 1, value: { entries: Object.entries(results).map(([k, v]) => ({ key: slotKey(k), value: v })) } },
      { key: 2, value: [] },
      { key: 4, value: 5 },
    ],
  };
}

/** The full numeric DB batch root `{3:{0:<batch>}}`. */
function numericBatchReply(results: Record<string, WireValue>): Uint8Array {
  return bytesOfValue({ entries: [{ key: 3, value: { entries: [{ key: 0, value: batchBody(results) }] } }] });
}

/** A subscribe grant union above 2^53 (width probe; vectors pin sub 7). */
function grantActive(sub: bigint): WireValue {
  return { entries: [{ key: 9, value: { entries: [{ key: 0, value: true }, { key: 1, value: 1n }, { key: 2, value: sub }] } }] };
}

// ─── native fake socket (public ShamirClient path) ───────────────────────────

class FakeSocket implements Socket {
  sent: Uint8Array[] = [];
  messageHandler: ((data: Uint8Array) => void) = () => {};
  closeHandler: ((err?: Error) => void) = () => {};
  private _closed = false;
  send(data: Uint8Array): void { if (this._closed) throw new Error('connection closed'); this.sent.push(data); }
  onMessage(handler: (data: Uint8Array) => void): void { this.messageHandler = handler; }
  onClose(handler: (err?: Error) => void): void { this.closeHandler = handler; }
  close(): Promise<void> { this._closed = true; this.closeHandler(); return Promise.resolve(); }
  pushFrame(body: Uint8Array): void {
    const buf = new Uint8Array(4 + body.length);
    const len = body.length >>> 0;
    buf[0] = (len >>> 24) & 0xff; buf[1] = (len >>> 16) & 0xff;
    buf[2] = (len >>> 8) & 0xff; buf[3] = len & 0xff;
    buf.set(body, 4);
    this.messageHandler(buf);
  }
}

function fakePlatform(): Platform {
  return {
    hmacSha256: (_k, _d) => new Uint8Array(32),
    sha256: (_d) => new Uint8Array(32),
    randomBytes: (n) => new Uint8Array(n),
    timingSafeEqual: (a, b) => {
      if (a.length !== b.length) return false;
      let diff = 0;
      for (let i = 0; i < a.length; i++) diff |= (a[i] as number) ^ (b[i] as number);
      return diff === 0;
    },
    argon2id: async () => new Uint8Array(32),
    openSocket: async () => { throw new Error('not used'); },
  };
}

type ClientCtor = new (
  platform: Platform,
  framer: WsFramer,
  sessionId: Uint8Array,
  serverPubKey: Uint8Array,
  expiresAtNs: bigint,
  resumptionTicket?: Uint8Array,
  resumptionExpiresAtNs?: bigint,
  serverQueryVersion?: number,
  requestTimeoutMs?: number,
  normalizedUser?: string,
  channelBinding?: unknown,
  trustedPin?: Uint8Array,
  dictionaries?: DictionaryCache,
) => ShamirClient;

/** The delivered dictionary a real auth_ok would have carried for
 * ('app','main'): FK1-D §4 — INSERT rows lower to id-keyed msgpack through
 * it, so an INSERT fixture must seed it (a bare `new ShamirClient` has no
 * delivery channel). */
function deliveredDictionaries(entries: readonly [bigint, string][]): DictionaryCache {
  const cache = new DictionaryCache();
  const snapshot: DictionarySnapshot = {
    database: 'app', repo: 'main',
    incarnation: new Uint8Array(16),
    watermark: BigInt(entries.length), complete: true,
    entries: [...entries],
  };
  cache.applySnapshots([snapshot]);
  return cache;
}

function buildClient(socket: FakeSocket, dictionaries?: DictionaryCache): ShamirClient {
  const framer = new WsFramer(socket);
  const Ctor = ShamirClient as unknown as ClientCtor;
  return new Ctor(
    fakePlatform(), framer, new Uint8Array(32), new Uint8Array(32), BigInt(0),
    undefined, undefined, undefined, undefined, undefined, undefined, undefined,
    dictionaries,
  );
}

/**
 * The last frame the client handed to `Socket.send` — EXACTLY as
 * production writes it (`WsFramer.send`, core/protocol/framing.ts:271-280):
 * a 4-byte big-endian length prefix + the msgpack envelope body
 * `{ sid, rid, req }`. Fails naming the frames seen when the client sent
 * nothing (sends are synchronous inside `execute`/`runLive`, so an empty
 * `sent` means the encode refused the request).
 */
function sentFrame(socket: FakeSocket): Uint8Array {
  const frame = socket.sent[socket.sent.length - 1];
  if (frame === undefined) {
    throw new Error(
      `no frame was sent (frames seen: ${String(socket.sent.length)})`,
    );
  }
  return frame;
}

/** Split the last sent frame as production wrote it and return `{rid, req}`. */
function lastRequest(socket: FakeSocket): { rid: number; req: Uint8Array } {
  const envelope = decodeRequestEnvelope(sentFrame(socket).subarray(4));
  const rid = envelope.requestId;
  if (typeof rid !== 'number' || !Number.isSafeInteger(rid) || rid < 0) {
    throw new Error(`sent frame envelope carries no numeric rid: ${String(rid)}`);
  }
  return { rid, req: envelope.req };
}

function reply(socket: FakeSocket, rid: number, res: Uint8Array): void {
  socket.pushFrame(numericResponseEnvelope(rid, res));
}

const hexOfBytes = (bytes: Uint8Array): string =>
  [...bytes].map((byte) => byte.toString(16).padStart(2, '0')).join('');

/** Bigint-safe JSON for failure prints (bigint -> "123n", bytes -> 0x hex). */
function debugJson(value: unknown): string {
  try {
    return JSON.stringify(value, (_key: string, item: unknown) => {
      if (typeof item === 'bigint') return `${item.toString()}n`;
      if (item instanceof Uint8Array) return `0x${hexOfBytes(item)}`;
      return item;
    });
  } catch (error) {
    return `<unprintable: ${String(error)}>`;
  }
}

/** Print one numeric reply body: the decoded shape, or its bytes if it refuses. */
function debugReply(bytes: Uint8Array): string {
  try {
    return debugJson(decodeDbResponse(bytes));
  } catch {
    return `0x${hexOfBytes(bytes)}`;
  }
}

// ─── token WS fake socket (public createTokenWsClient path) ─────────────────

class TokenWireSocket implements TokenSocket {
  readonly frames: Uint8Array[] = [];
  private message: ((data: Uint8Array) => void) | undefined;
  private readonly early: Uint8Array[] = [];
  private responder: ((rid: number, req: Uint8Array) => void) | undefined;
  async close(): Promise<void> {}
  send(data: Uint8Array): void {
    this.frames.push(data);
    const outer = decodeRequestEnvelope(data);
    if (outer.requestId === undefined) throw new Error('token request envelope has no rid');
    if (this.responder) this.responder(outer.requestId, outer.req);
  }
  onMessage(handler: (data: Uint8Array) => void): void { this.message = handler; for (const frame of this.early.splice(0)) handler(frame); }
  onClose(_handler: (event: TokenSocketCloseEvent) => void): void {}
  onRespond(responder: (rid: number, req: Uint8Array) => void): void { this.responder = responder; }
  receive(value: unknown): void {
    const data = mockSessionEnvelope(value) ?? encodeTokenPayload(value);
    if (this.message) this.message(data); else this.early.push(data);
  }
}

async function openTokenClient(socket: TokenWireSocket) {
  const token = ApiToken.from(`shk1.${'A'.repeat(21)}A.${'A'.repeat(42)}A`);
  const platform: TokenPlatform = {
    runtime: 'node',
    requestHttp: async () => { throw new Error('HTTP must not be used'); },
    async openTokenSocket() { return socket; },
    async close() {},
  };
  return createTokenWsClient(
    { auth: 'token', channel: 'ws', token, url: 'wss://example.test' },
    () => platform,
    async () => {
      socket.receive({ ok: true, sid: new Uint8Array(32).fill(1), expires_at_ns: 1n });
      return socket;
    },
  );
}

/** A subscribe batch with one source, added under `alias`. */
function liveBatch(db: { batch(): Batch }, alias: string): Batch {
  return db.batch().add(alias, subscribe([{ store: 'main', table: 'users' }]));
}

// ─── native tests ────────────────────────────────────────────────────────────

describe('native numeric-only client (public ShamirClient path)', () => {
  it('every_session_request_uses_the_numeric_root_adapters', async () => {
    // OLD behavior (guard): named bytes, generic named decode, handle from
    // the strict named grant reader.
    const socket = new FakeSocket();
    const client = buildClient(socket);
    const db = client.db('app');
    const batch = liveBatch(db, 'a');
    const pending = db.runLive(batch);
    await Promise.resolve();
    const { rid, req } = lastRequest(socket);
    const decoded = decodeDbRequest(req) as Record<string, unknown>;
    expect(decoded.op).toBe('execute');
    reply(socket, rid, numericBatchReply({ '0': resultSlot(vectorValue('subresultvalue-grant-active')) }));
    const live = await pending;
    expect(live.subs.a?.subId).toBe(7);
    await client.close();
  });

  it('execute_uses_numeric_root_encoding_by_construction', async () => {
    const socket = new FakeSocket();
    const client = buildClient(socket);
    const pending = client.execute('app', { id: 1, queries: { r: { from: 'users' } } });
    await Promise.resolve();
    const { rid, req } = lastRequest(socket);
    // Numeric root adapters round-trip the SAME request value.
    const decoded = decodeDbRequest(req) as Record<string, unknown>;
    expect(decoded.op).toBe('execute');
    const batch = decoded.batch as { queries: Record<string, Record<string, unknown>> };
    // The C4m QueryEntry named form: the op rides the `op` field, tagged
    // with the BatchOp `variant` discriminator beside its payload.
    const entry = batch.queries['0'] as Record<string, unknown> | undefined;
    const opForm = entry?.op as { variant?: unknown } | undefined;
    expect(opForm?.variant).toBe('from'); // C4m discriminator added
    reply(socket, rid, numericBatchReply({ '0': resultSlot({ entries: [{ key: 'x', value: 1 }] }) }));
    const response = await pending;
    expect(response.results.r).toBeDefined();
    await client.close();
  });

  it('a_named_reply_to_a_numeric_request_is_refused_fail_closed: legacy named grant never negotiates', async () => {
    const socket = new FakeSocket();
    const client = buildClient(socket);
    const db = client.db('app');
    const pending = db.runLive(liveBatch(db, 'a'));
    await Promise.resolve();
    const { rid } = lastRequest(socket);
    // A default-off server answers with the legacy NAMED batch + named grant.
    reply(socket, rid, encode({
      kind: 'batch',
      response: {
        id: 1,
        results: { a: { records: [], value: { subscription_grant: true, sources_count: 1, sub: 7 } } },
        execution_plan: [],
        execution_time_us: 1,
      },
    }));
    await expect(pending).rejects.toThrow(/named reply to a numeric request/i);
    await client.close();
  });

  it('granted_and_cap_refused_in_one_reply: only the granted alias gets a handle', async () => {
    // OLD behavior: no numeric reply could be decoded at all (string `kind`
    // guard), so no handle could ever be claimed by the public path.
    const socket = new FakeSocket();
    const client = buildClient(socket);
    const db = client.db('app');
    const batch = db.batch().add('ok', subscribe([{ store: 'main', table: 'users' }])).add('cap', subscribe([{ store: 'main', table: 'users' }]));
    const pending = db.runLive(batch);
    await Promise.resolve();
    const { rid } = lastRequest(socket);
    reply(socket, rid, numericBatchReply({
      '0': resultSlot(vectorValue('subresultvalue-grant-active')),
      '1': resultSlot(vectorValue('subresultvalue-grant-cap-refusal')),
    }));
    const live = await pending;
    expect(live.subs.ok?.subId).toBe(7);
    expect(live.subs.cap).toBeUndefined();
    const capValue = live.response.results.cap?.value as Record<string, unknown>;
    // The numeric grant refusal carries the Rust WireFault map (vector
    // `subresultvalue-grant-cap-refusal` field 3 = `{0:code}`); the
    // "subscription limit reached" sentence is the named-profile rendering
    // and never rides the numeric wire.
    expect(capValue.error).toEqual({ code: 10 });
    expect(capValue.sub).toBeUndefined();
    expect(live.response.results.ok?.value).toEqual({
      subscription_grant: true, sources_count: 1n, sub: 7,
    });
    await client.close();
  });

  it('exact_u64_ids_survive: sub above 2^53 and the u64::MAX unsubscribe echo', async () => {
    // OLD behavior: ids were read through the generic named decode and the
    // legacy grant reader with no width contract beyond safe numbers.
    const socket = new FakeSocket();
    const client = buildClient(socket);
    const db = client.db('app');
    const big = 9007199254740993n; // 2^53 + 1
    const batch = db.batch()
      .add('big', subscribe([{ store: 'main', table: 'users' }]))
      .add('bye', unsubscribeOp(0xffff_ffff_ffff_ffffn));
    const pending = db.runLive(batch);
    await Promise.resolve();
    const { rid } = lastRequest(socket);
    reply(socket, rid, numericBatchReply({
      '0': resultSlot(grantActive(big)),
      '1': resultSlot(vectorValue('subresultvalue-unsubscribe-max')),
    }));
    const live = await pending;
    expect(live.subs.big?.subId).toBe(big);
    const bye = live.response.results.bye?.value as Record<string, unknown>;
    expect(bye).toEqual({ unsubscribe_grant: true, sub_id: 0xffff_ffff_ffff_ffffn });
    expect(live.subs.bye).toBeUndefined(); // unsubscribe: no handle
    await client.close();
  });

  it('a_lookalike_at_a_non_designated_alias_stays_data', async () => {
    // OLD behavior: runLive walked ALL results through the named grant
    // reader with the expectation checked only when the alias matched, so
    // a perfect lookalike at an unrelated alias could not be excluded.
    // The wire keys results by OpSlot now, so the lookalike rides a REAL
    // op slot (`x` is declared as a plain read) that carries NO grant
    // expectation — only subscribe slots are grant-checked.
    const socket = new FakeSocket();
    const client = buildClient(socket);
    const db = client.db('app');
    const batch = db.batch()
      .add('a', subscribe([{ store: 'main', table: 'users' }]))
      .add('x', Query.from('users'));
    const pending = db.runLive(batch);
    await Promise.resolve();
    const { rid } = lastRequest(socket);
    reply(socket, rid, numericBatchReply({
      '0': resultSlot(vectorValue('subresultvalue-grant-active')),
      '1': resultSlot({ entries: [{ key: 'sub', value: 7 }] }), // row data lookalike
    }));
    const live = await pending;
    expect(live.subs.a?.subId).toBe(7);
    expect(live.subs.x).toBeUndefined();
    // The lookalike is ordinary user DATA at a non-grant slot: it is
    // projected to the user's own fields, never read as a grant.
    expect(live.response.results.x?.value).toEqual({ sub: 7 });
    await client.close();
  });

  it('a_nested_alias_inherits_nothing_from_the_top_level_expectations', async () => {
    const socket = new FakeSocket();
    const client = buildClient(socket);
    const db = client.db('app');
    const batch = db.batch()
      .add('a', subscribe([{ store: 'main', table: 'users' }]))
      .add('n', { batch: { id: 2, queries: { inner: subscribe([{ store: 'main', table: 'users' }]) } } });
    const pending = db.runLive(batch);
    await Promise.resolve();
    const { rid } = lastRequest(socket);
    reply(socket, rid, numericBatchReply({
      '0': resultSlot(vectorValue('subresultvalue-grant-active')),
      '1': resultSlot({ entries: [{ key: 'nested', value: 'data' }] }),
    }));
    const live = await pending;
    expect(live.subs.a?.subId).toBe(7);
    expect(live.subs.n).toBeUndefined();
    expect(live.subs.inner).toBeUndefined();
    // The nested alias's value is ordinary user data, projected to the
    // user's own fields; no handle is registered for it or its inner alias.
    expect(live.response.results.n?.value).toEqual({ nested: 'data' });
    await client.close();
  });

  it('two_pending_rids_with_different_expectations_interleave: each rid is checked against its own request', async () => {
    const socket = new FakeSocket();
    const client = buildClient(socket);
    // `events` is SubscriptionSource member 2 — the Rust serializer writes
    // it on every source, so the raw literal must carry the builder default.
    const first = client.execute('app', { id: 1, queries: { a: { subscribe: [{ table: 'users', events: 'all' }] } } });
    const second = client.execute('app', { id: 2, queries: { u: { unsubscribe: 7 } } });
    await Promise.resolve();
    const frames = socket.sent.map((bytes) =>
      // Strip the 4-byte length prefix `WsFramer.send` prepends.
      decodeRequestEnvelope(bytes.subarray(4)),
    );
    const ridSubscribe = frames[0]?.requestId as number;
    const ridUnsub = frames[1]?.requestId as number;
    expect(ridUnsub).not.toBe(ridSubscribe);
    // Reverse completion order: the unsubscribe echo FIRST.
    reply(socket, ridUnsub, numericBatchReply({ '0': resultSlot(vectorValue('subresultvalue-unsubscribe-seven')) }));
    reply(socket, ridSubscribe, numericBatchReply({ '0': resultSlot(vectorValue('subresultvalue-grant-active')) }));
    const [subscribed, unsubscribed] = await Promise.all([first, second]);
    expect(subscribed.results.a?.value).toEqual({ subscription_grant: true, sources_count: 1n, sub: 7 });
    expect(unsubscribed.results.u?.value).toEqual({ unsubscribe_grant: true, sub_id: 7 });
    await client.close();
  });

  it('a_sources_count_mismatch_refuses_the_whole_request', async () => {
    const socket = new FakeSocket();
    const client = buildClient(socket);
    const db = client.db('app');
    // Two sources requested; the shared vector echoes ONE.
    const batch = db.batch().add('a', subscribe([{ store: 'main', table: 'users' }, { store: 'main', table: 'items' }]));
    const pending = db.runLive(batch);
    await Promise.resolve();
    const { rid } = lastRequest(socket);
    reply(socket, rid, numericBatchReply({ '0': resultSlot(vectorValue('subresultvalue-grant-active')) }));
    await expect(pending).rejects.toThrow(/does not match the executed op|mismatch/i);
    await client.close();
  });

  it('the_numeric_rewrite_never_mutates_the_caller_batch', async () => {
    // The dial rewrites TableRef serde forms (string / tuple) and tags
    // variants into its own request copy; the caller's batch — reused by a
    // named-mode retry or a second send — must come out byte-identical.
    const socket = new FakeSocket();
    const client = buildClient(socket);
    const batch = {
      id: 1,
      queries: {
        a: subscribe([{ store: 'main', table: 'users' }]),
        r: { from: 'users' },
        t: { from: ['other', 'items'] },
      },
    };
    const before = structuredClone(batch) as Record<string, unknown>;
    const pending = client.execute('app', batch);
    await Promise.resolve();
    const { rid } = lastRequest(socket);
    reply(socket, rid, numericBatchReply({ '0': resultSlot(vectorValue('subresultvalue-grant-active')) }));
    await pending;
    // toEqual prints ACTUAL (the batch after the send) and EXPECTED (the
    // pre-send snapshot) on failure.
    expect(batch).toEqual(before);
    // Pin the serde shapes explicitly: still the builder forms, read
    // through the batch's OWN types (SubscribeOp / the literal entries) —
    // no Record casts over the builder value.
    const sources = batch.queries.a.subscribe;
    expect(sources[0]?.table).toBe('users'); // the builder's string form, NOT {repo, table}
    expect(batch.queries.r.from).toBe('users');
    expect(batch.queries.t.from).toEqual(['other', 'items']);
    await client.close();
  });
});

// ─── numeric request discriminator rule (Rust BatchOp::deserialize) ──────────

describe('numeric request discriminator rule (Rust BatchOp::deserialize)', () => {
  it('pins the dial discriminator table against the C4m adapter table and the Rust op_kind list', () => {
    // The C4m BatchOp adapter's closed VARIANTS table (wire name per row).
    const adapterSource = readFileSync(new URL(
      '../../core/support/wire-dict/adapters/c4m/batch-op.ts',
      import.meta.url,
    ), 'utf8');
    const adapterKeys = [...new Set(
      [...adapterSource.matchAll(/\['([a-z_]+)',\s*(?:'[A-Za-z0-9_]+'|undefined)\]/g)]
        .map((match) => match[1] as string),
    )].sort();
    // The Rust discriminator list: the `wire` key of every BatchOp variant
    // in the shared snapshot (`wire-dictionary.json`, generated from the
    // BatchOp source — the named `op_kind.rs` list was deleted with the
    // named surface).
    const snapshot = JSON.parse(readFileSync(new URL(
      '../../../../../../docs/guide-docs/client-server-protocol-spec/wire-dictionary.json',
      import.meta.url,
    ), 'utf8')) as { types: { BatchOp: { variants: readonly { wire: string }[] } } };
    const rustKeys = [...new Set(snapshot.types.BatchOp.variants.map((variant) => variant.wire))].sort();
    const dialKeys = [...BATCH_OP_DISCRIMINATOR_KEYS].sort();
    // Both comparisons print actual and expected arrays on failure.
    expect(dialKeys).toEqual(adapterKeys);
    expect(dialKeys).toEqual(rustKeys);
  });

  /** The numeric DbRequest decoded from the FIRST frame the client sent. */
  function sentRequest(socket: FakeSocket): Record<string, unknown> {
    return decodeDbRequest(lastRequest(socket).req) as Record<string, unknown>;
  }

  /** Answer the first frame's rid with a granted numeric batch reply.
   * The harness only answers single-op bodies, so the grant rides slot 0. */
  function replyGranted(socket: FakeSocket): void {
    reply(socket, lastRequest(socket).rid, numericBatchReply({
      '0': resultSlot({ entries: [{ key: 'x', value: 1 }] }),
    }));
  }

  /** The tagged op form of one slot in the DECODED numeric request. */
  function decodedOp(request: Record<string, unknown>, slot: string): Record<string, unknown> {
    const batch = request.batch as { queries: Record<string, Record<string, unknown>> };
    return batch.queries[slot]?.op as Record<string, unknown>;
  }

  /** The rewritten QueryEntry of one alias from the dial's exported
   * request rewrite. `numericRequestForm` takes the DbRequest the public
   * path sends (`{op: 'execute', query_version, db, batch}` — see
   * client.execute), so the harness wraps the built batch the same way
   * and reads `batch.queries[slot]` through the documented `unknown` hop. */
  function formEntry(batch: object, slot: string): Record<string, unknown> {
    const request = { op: 'execute', query_version: 4, db: 'app', batch };
    const rewritten = numericRequestForm(request) as unknown as {
      batch: { queries: Record<string, Record<string, unknown>> };
    };
    return (rewritten.batch.queries[slot] ?? {}) as Record<string, unknown>;
  }

  it('a_paginated_read_encodes_the_limit_offset_variant_beside_the_table_ref', async () => {
    // The builder's `{mode:"LimitOffset"}` is the Pagination enum's
    // `LimitOffset` variant and `from` is the adapter's `{repo,table}` ref:
    // the WHOLE request frame is pinned against the same production root
    // encoder fed the adapter named form directly (an independent numeric
    // byte oracle, not a structural check of an intermediate object).
    const socket = new FakeSocket();
    const client = buildClient(socket);
    const pending = client.execute('app', { id: 1, queries: { r: Query.from('users').limit(5).offset(10).build() } });
    await Promise.resolve();
    const { rid, req } = lastRequest(socket);
    const expected = encodeDbRequest({
      op: 'execute',
      query_version: 4,
      db: 'app',
      batch: {
        id: 1,
        queries: {
          '0': {
            op: {
              variant: 'from',
              from: { repo: 'main', table: 'users' },
              pagination: { variant: 'LimitOffset', limit: 5, offset: 10 },
            },
          },
        },
      },
    });
    expect(hexOfBytes(req)).toBe(hexOfBytes(expected));
    replyGranted(socket);
    await pending;
    await client.close();
  });

  it('insert_discriminates_on_insert_into', async () => {
    const socket = new FakeSocket();
    const client = buildClient(socket, deliveredDictionaries([[1n, 'a']]));
    const pending = client.execute('app', { id: 1, queries: { i: insert('users', [{ a: 1 }]) } });
    await Promise.resolve();
    const op = decodedOp(sentRequest(socket), '0') as { variant?: unknown };
    expect(op.variant).toBe('insert_into');
    replyGranted(socket);
    await pending;
    await client.close();
  });

  it('update_with_set_discriminates_on_update: `update` + `set` is Update (direct form call)', () => {
    const where = filter.eq('a', 1);
    // The public `set` takes an ordinary JS value (`WriteValue`), so the row
    // is `{a: 2}`; the numeric arrow-map that carries it is the ADAPTER's
    // `{entries:[{key,value}]}` form (the QueryValue wire rule,
    // shamir-types `src/types/value.rs` serialize: a map is string-keyed
    // entries, never a user field renamed).
    const opBuilder = update('users').set({ a: 2 }).where(where).build();
    const entry = formEntry({ id: 1, queries: { u: opBuilder } }, '0');
    const op = entry.op as { variant?: unknown; update?: unknown; set?: unknown; where?: unknown };
    expect(op.variant).toBe('update'); // NOT 'set': update is the discriminator
    expect(op.update).toEqual({ repo: 'main', table: 'users' }); // the TableRef rewritten
    expect(op.set).toEqual({ entries: [{ key: 'a', value: 2 }] }); // the row lowered to one ordered map
    expect(op.where).toEqual({ variant: 'eq', field: ['a'], value: { variant: 'Int', value: 1 } }); // Filter adapter's variant form
  });

  it('set_without_update_discriminates_on_set: the upsert keeps its own variant', async () => {
    const socket = new FakeSocket();
    const client = buildClient(socket);
    const pending = client.execute('app', { id: 1, queries: { s: upsert('users', 1, { a: 1 }) } });
    await Promise.resolve();
    const op = decodedOp(sentRequest(socket), '0') as { variant?: unknown };
    expect(op.variant).toBe('set');
    replyGranted(socket);
    await pending;
    await client.close();
  });

  it('delete_discriminates_on_delete_from (direct form call)', () => {
    const where = filter.eq('a', 1);
    const entry = formEntry({ id: 1, queries: { d: del('users', where) } }, '0');
    const op = entry.op as { variant?: unknown; delete_from?: unknown; where?: unknown };
    expect(op.variant).toBe('delete_from');
    expect(op.delete_from).toEqual({ repo: 'main', table: 'users' }); // the TableRef rewritten
    // The builder's internally tagged `{op:"eq",…}` filter becomes the Filter
    // adapter's `{variant:"eq",…}` form (`read/filter/filter_enum.rs`,
    // `#[serde(tag = "op")]` on the named side, numeric variant ids on the wire).
    expect(op.where).toEqual({ variant: 'eq', field: ['a'], value: { variant: 'Int', value: 1 } });
  });

  it('a_builder_filter_with_a_named_field_is_refused_with_nothing_sent', async () => {
    // The numeric Filter `field` member is the Target of design §4: a path
    // of NONZERO FIELD IDS (or the {0: slot}/{1: nil} maps) — field-name
    // strings are refused by the production encoder (`c4e/filter.ts`
    // writeTarget), and no field-id resolver through the delivered
    // dictionary exists yet (`lower-filter.ts` keeps the named form), so
    // the dial FAILS CLOSED: nothing is sent, the request rejects with the
    // adapter's typed error. (A producible positive frame needs the
    // out-of-write-set resolver; pinned here until then.)
    const socket = new FakeSocket();
    const client = buildClient(socket);
    const pending = client.execute('app', { id: 1, queries: { r: Query.from('users').where(filter.eq('a', 1)).build() } });
    await expect(pending).rejects.toThrow(TypeError); // writeTarget's typed refusal
    expect(socket.sent).toHaveLength(0); // NOTHING left the client
    await client.close();
  });

  it('nested_batch_entry_and_its_inner_queries_get_the_same_rule', async () => {
    const socket = new FakeSocket();
    const client = buildClient(socket);
    const pending = client.execute('app', {
      id: 1,
      queries: { n: { batch: { id: 2, queries: { inner: Query.from('users').build() } } } },
    });
    await Promise.resolve();
    const request = sentRequest(socket);
    const op = decodedOp(request, '0') as { variant?: unknown; batch?: Record<string, unknown> };
    expect(op.variant).toBe('batch');
    const nestedBatch = op.batch as { queries: Record<string, Record<string, unknown>> };
    const innerOp = nestedBatch.queries['0']?.op as { variant?: unknown } | undefined;
    expect(innerOp?.variant).toBe('from'); // the recursion retags the nested queries
    replyGranted(socket);
    await pending;
    await client.close();
  });

  it('an_entry_with_two_competing_discriminators_is_untagged_and_refused_with_nothing_sent', async () => {
    const socket = new FakeSocket();
    const client = buildClient(socket);
    const pending = client.execute('app', {
      id: 1,
      queries: { x: { from: 'users', insert_into: 'users' } },
    });
    await expect(pending).rejects.toThrow(TypeError); // the adapter's typed error, not a named fallback
    expect(socket.sent).toHaveLength(0); // NOTHING left the client
    await client.close();
  });

  it('an_entry_with_no_discriminator_is_untagged_and_refused_with_nothing_sent', async () => {
    const socket = new FakeSocket();
    const client = buildClient(socket);
    const pending = client.execute('app', { id: 1, queries: { x: { limit: 5 } } });
    await expect(pending).rejects.toThrow(TypeError);
    expect(socket.sent).toHaveLength(0);
    await client.close();
  });

  it('a_plain_object_row_lowers_to_id_keyed_msgpack_rows_through_the_delivered_dictionary', async () => {
    // FK1-D §8: an ordinary JS row is DATA, never a wrapper — it lowers to
    // ONE id-keyed msgpack BIN row (`records_idmsgpack`), every map key the
    // canonical K(F) FieldId bin through the delivered dictionary. A user
    // field literally named `entries` stays a field (it becomes FieldId 2),
    // never a wrapper reinterpretation; the values keep their exact shapes
    // (u64 scalar 1, array [1, 2]). No shared Rust vector pins this exact
    // row, so the rows are decoded STRICTLY through the generic reader and
    // asserted field by field — the byte-level goldens live in the
    // bridge-request insert cases (`insertop-records-idmsgpack`,
    // `insertop-returning-address`).
    const socket = new FakeSocket();
    const client = buildClient(socket, deliveredDictionaries([[1n, 'a'], [2n, 'entries']]));
    const pending = client.execute('app', {
      id: 1,
      queries: { i: insert('users', [{ a: 1, entries: [1, 2] }]) },
    });
    await Promise.resolve();
    const op = decodedOp(sentRequest(socket), '0') as Record<string, unknown>;
    expect(op.variant).toBe('insert_into');
    expect(op.insert_into).toEqual({ repo: 'main', table: 'users' });
    // Member `values` is REPLACED by `records_idmsgpack` — the named row
    // form must not survive the lowering.
    expect(op.values).toBeUndefined();
    const rows = op.records_idmsgpack as Uint8Array[];
    expect(rows).toHaveLength(1);
    const decoded = new StrictReader(rows[0] as Uint8Array).readValue() as {
      entries: { key: unknown; value: unknown }[];
    };
    expect(Object.keys(decoded)).toEqual(['entries']);
    // The generic reader surfaces each K(F) key as its raw BIN bytes: the
    // canonical little-endian FieldId form (bin1(1), bin1(2)).
    expect(decoded.entries).toEqual([
      { key: new Uint8Array([1]), value: 1 },
      { key: new Uint8Array([2]), value: [1, 2] },
    ]);
    replyGranted(socket);
    await pending;
    await client.close();
  });

  it('a_numeric_row_envelope_decodes_to_its_typed_row_record', async () => {
    // The numeric wire knows only the tagged QueryRecord row envelopes
    // (`c4k/query-record.ts`): a tag-22 full row carries its value as a BIN
    // DVal map keyed by the canonical K(F) FieldId bins, and the decoded
    // named form is the typed `{rowKind, value}` record — never a bare
    // user-fields map (the named row form has no numeric encoding).
    const socket = new FakeSocket();
    const client = buildClient(socket);
    const pending = client.execute('app', { id: 1, queries: { r: Query.from('users').build() } });
    await Promise.resolve();
    const { rid } = lastRequest(socket);
    // One tag-22 full row: BIN member 0 = map {K(F)=1: 1, K(F)=2: 'x'}.
    const inner = new WireWriter();
    inner.writeMapHeader(2);
    inner.writeBin(Uint8Array.from([1])); // little-endian FieldId 1
    inner.writeSigned(1);
    inner.writeBin(Uint8Array.from([2])); // little-endian FieldId 2
    inner.writeStr('x');
    const row: WireValue = {
      entries: [{ key: 22, value: { entries: [{ key: 0, value: inner.finish() }] } }],
    };
    reply(socket, rid, numericBatchReply({ '0': rowSlot([row]) }));
    const response = await pending;
    // The typed full-row record: the DVal map keys decode as bigint field ids.
    expect(response.results.r?.records[0]).toEqual({
      rowKind: 'full',
      value: { entries: [{ key: 1n, value: 1 }, { key: 2n, value: 'x' }] },
    });
    await client.close();
  });

});

// ─── token WS tests ──────────────────────────────────────────────────────────

describe('token WebSocket numeric-only client (public createTokenWsClient path)', () => {
  it('every_token_request_uses_numeric_root_encoding_by_construction', async () => {
    const socket = new TokenWireSocket();
    socket.onRespond((rid) => {
      socket.receive({ rid, res: numericBatchReply({ '0': rowSlot([]) }) });
    });
    const client = await openTokenClient(socket);
    await client.executeWithTouch('app', Batch.create().add('read', { from: 'users' }).build());
    const outer = decodeRequestEnvelope(socket.frames[0] as Uint8Array);
    const req = decodeDbRequest(outer.req) as Record<string, unknown>;
    expect(req.op).toBe('execute');
    const queries = (req.batch as { queries: Record<string, Record<string, unknown>> }).queries;
    expect((queries['0']?.op as { variant?: string }).variant).toBe('from');
    await client.close();
  });

  it('numeric_token_runLive_granted_and_cap_refused_in_one_reply', async () => {
    // OLD behavior: the token WS had no codec option at all; its runLive
    // iterated every result value through the named grant reader with no
    // request alias/count filter.
    const socket = new TokenWireSocket();
    const replies: Uint8Array[] = [];
    socket.onRespond((rid, req) => {
      const request = decodeDbRequest(req) as Record<string, unknown>;
      expect(request.op).toBe('execute'); // numeric round-trip of the body
      const queries = (request.batch as { queries: Record<string, unknown> }).queries;
      // Each request gets ITS OWN reply: the handle's later `_unsub`
      // execute is answered with the unsubscribe echo, never with a
      // grant-slot body — a numeric grant union at an UNDESIGNATED alias
      // is refused by the generic carrier (the shared QueryValue adapter
      // denies the union's integer map keys).
      const isUnsubEcho = Object.values(queries).some((entry) =>
        (entry as { op?: { variant?: string } } | undefined)?.op?.variant === 'unsubscribe');
      const body = isUnsubEcho
        ? numericBatchReply({ '0': resultSlot(vectorValue('subresultvalue-unsubscribe-seven')) })
        : numericBatchReply({
          '0': resultSlot(vectorValue('subresultvalue-grant-active')),
          '1': resultSlot(vectorValue('subresultvalue-grant-cap-refusal')),
        });
      replies.push(body);
      socket.receive({ rid, res: body });
    });
    const client = await openTokenClient(socket);
    const db = client.db('app');
    const batch = db.batch().add('ok', subscribe([{ store: 'main', table: 'users' }])).add('cap', subscribe([{ store: 'main', table: 'users' }]));
    try {
      const live: TokenLiveResult = await db.runLive(batch);
      expect(live.subs.ok?.subId).toBe(7);
      expect(live.subs.cap).toBeUndefined();
      const capValue = live.response.results.cap?.value as Record<string, unknown>;
      // Numeric WireFault, not the named sentence (see the native case above).
      expect(capValue.error).toEqual({ code: 10 });
      await live.subs.ok?.unsubscribe();
    } catch (error) {
      // Name the stage and print every reply body the responder produced
      // (bigint-safe), so the next regression is diagnosable from the log.
      throw new Error(
        `token numeric dial rejected (receive decode / grant projection / normalizeNamedShape / validator): ${String(error)}; replies: [${replies.map(debugReply).join(', ')}]`,
      );
    }
    await client.close();
  });

  it('numeric_token_runLive_refuses_a_legacy_named_grant_fail_closed', async () => {
    const socket = new TokenWireSocket();
    socket.onRespond((rid) => {
      socket.receive({ rid, res: encodeTokenPayload({
        kind: 'batch',
        response: {
          id: 1,
          results: { ok: { records: [], value: { subscription_grant: true, sources_count: 1, sub: 7 } } },
          execution_plan: [],
          execution_time_us: 1,
        },
      }) });
    });
    const client = await openTokenClient(socket);
    const db = client.db('app');
    const pending = db.runLive(db.batch().add('ok', subscribe([{ store: 'main', table: 'users' }])));
    // The token client deliberately masks reply-decode failure detail
    // behind the shared protocol-error terminator (a security property):
    // the typed CLASS and code are the contract, not the refusal message.
    const rejection = expect(pending).rejects.toBeInstanceOf(TokenTransportError);
    await rejection;
    await expect(pending).rejects.toMatchObject({ code: 'protocol_error' });
    await client.close();
  });

  it('numeric_token_unsubscribe_echo_keeps_the_exact_u64_id', async () => {
    const socket = new TokenWireSocket();
    socket.onRespond((rid) => {
      socket.receive({ rid, res: numericBatchReply({ '0': resultSlot(vectorValue('subresultvalue-unsubscribe-max')) }) });
    });
    const client = await openTokenClient(socket);
    const db = client.db('app');
    let live: TokenLiveResult;
    try {
      live = await db.runLive(db.batch().add('bye', unsubscribeOp(0xffff_ffff_ffff_ffffn)));
    } catch (error) {
      throw new Error(`token validator rejected the projected numeric reply (unsubscribe echo): ${String(error)}`);
    }
    const bye = live.response.results.bye?.value as Record<string, unknown>;
    expect(bye).toEqual({ unsubscribe_grant: true, sub_id: 0xffff_ffff_ffff_ffffn });
    expect(live.subs.bye).toBeUndefined();
    await client.close();
  });
});
