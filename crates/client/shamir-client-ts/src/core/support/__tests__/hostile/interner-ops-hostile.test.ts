/**
 * Hostile-input tests for `core/support/interner-ops.ts` (task #2148):
 * `encodeRecordIdMsgpack` output as fuzz seed, `deinternResponse`'s
 * hand-written id-keyed map reader (`decodeIdKeyedRecord`,
 * `readMapLen`, `skipMsgpackValue`) as decoder under test.
 *
 * Oracle: the decoder either returns normally or refuses with a typed
 * `ShamirDbError` (`de-intern:` detail) — never a raw `Error`,
 * RangeError/TypeError or a leaked library error.
 */

import { describe, it, expect } from 'vitest';
import { InternerCacheRegistry } from '../../dictionary/field-map.js';
import { deinternResponse, encodeRecordIdMsgpack } from '../../dictionary/interner-ops.js';
import { ShamirDbError } from '../../errors.js';
import {
  XorShift128,
  diag,
  hexDump,
  prefixes,
  replacements,
  inflations,
  randomInputs,
  timed,
  type MutCase,
} from './prng.js';
import type { BatchResponse, QueryResult } from '../../../types/write/batch.js';
import type { WireValue } from '../../../types/write/write.js';

const DB = 'db';
const REPOS = ['repo'];
const FIELDS = ['a', 'b', 'c'] as const;

// ── producers ───────────────────────────────────────────────────────────────

function makeRegistry(): InternerCacheRegistry {
  const reg = new InternerCacheRegistry();
  const fm = reg.getOrCreate(DB, REPOS[0]);
  FIELDS.forEach((name, i) => fm.insertEntry(name, BigInt(i + 1)));
  return reg;
}

/** Deterministic string-keyed record from the PRNG (small scalars only). */
function producerRecord(rng: XorShift128): Record<string, WireValue> {
  const rec: Record<string, WireValue> = {};
  for (const name of FIELDS) {
    const pick = rng.below(4);
    rec[name] =
      pick === 0 ? rng.below(1000)
      : pick === 1 ? `s${rng.below(100)}`
      : pick === 2 ? [rng.below(5), true, null]
      : true;
  }
  return rec;
}

const SEED_IDS = [0x4444_4444, 0x5555_5555, 0x6666_6666];

/** `encodeRecordIdMsgpack` producer seeds (≤ ~60 bytes). */
const SEEDS: Uint8Array[] = SEED_IDS.map((s) =>
  encodeRecordIdMsgpack(producerRecord(new XorShift128(s)), makeRegistry().getOrCreate(DB, REPOS[0])),
);

/**
 * Rewrite the REAL bin8 key header of a producer seed (offset 1:
 * `0xc4 <len>`) into a bin32 header with a declared 2^32-1 length.
 */
function bin32KeyU32max(seed: Uint8Array): MutCase {
  expect(seed[1], `seed without bin8 key header: ${hexDump(seed)}`).toBe(0xc4);
  const head = new Uint8Array([0xc6, 0xff, 0xff, 0xff, 0xff]);
  // The bin8 header is the marker at offset 1 and its length byte at offset 2.
  const bytes = new Uint8Array(1 + head.length + (seed.length - 3));
  bytes.set(seed.subarray(0, 1), 0);
  bytes.set(head, 1);
  bytes.set(seed.subarray(3), 1 + head.length);
  return { label: 'key-bin8->bin32-u32max', bytes, offset: 1, byte: 0xc6 };
}

/** First u32max inflation case of a seed (its real header, rewritten). */
function u32maxInflation(seed: Uint8Array): MutCase {
  const c = inflations(seed).find((x) => x.label.endsWith('u32max'));
  expect(c !== undefined, `no u32max inflation for ${hexDump(seed)}`).toBe(true);
  return c!;
}

// ── decoder harness ─────────────────────────────────────────────────────────

/** Drive the private decode path through the public `deinternResponse`. */
function run(bytes: Uint8Array): string {
  const result: QueryResult = {
    records: [bytes as unknown as Record<string, WireValue>],
  };
  const response: BatchResponse = {
    id: 0,
    results: { r: result },
    execution_plan: [],
    execution_time_us: 0,
  };
  try {
    deinternResponse(makeRegistry(), DB, response, REPOS);
    return 'ok';
  } catch (e) {
    if (e instanceof ShamirDbError) return 'typed';
    return `UNTYPED:${(e as Error).name}: ${(e as Error).message}`;
  }
}

/** Full contract: normal return or a typed ShamirDbError only. */
function expectSafe(c: MutCase, outcome: string): void {
  expect(
    outcome === 'ok' || outcome === 'typed',
    diag(c, outcome),
  ).toBe(true);
}

// ── properties ──────────────────────────────────────────────────────────────

describe('deinternResponse hostile record bytes', () => {
  it('empty and every proper prefix of producer seeds: ok or typed ShamirDbError', () => {
    SEEDS.forEach((s, i) =>
      prefixes(s).forEach((c) =>
        expectSafe({ ...c, label: `seed${i}/${c.label}` }, timed(c, run)),
      ),
    );
  }, 2000);

  it('0x00/0xff/0x7f/0x80 replacement at every offset: ok or typed ShamirDbError', () => {
    SEEDS.forEach((s, i) =>
      replacements(s).forEach((c) =>
        expectSafe({ ...c, label: `seed${i}/${c.label}` }, timed(c, run)),
      ),
    );
  }, 2000);

  it('inflated declared lengths/counts (own max, max+1, u32max): ok or typed ShamirDbError', () => {
    SEEDS.forEach((s, i) =>
      inflations(s).forEach((c) =>
        expectSafe({ ...c, label: `seed${i}/${c.label}` }, timed(c, run)),
      ),
    );
  }, 2000);

  it('200 pseudo-random byte strings: ok or typed ShamirDbError', () => {
    randomInputs(new XorShift128(0x0def_aced), 200, 256).forEach((c) =>
      expectSafe(c, timed(c, run)),
    );
  }, 2000);

  it('producer bin8 key rewritten to bin32/u32max refused WITHOUT proportional allocation', () => {
    // The declared bin32 key length is never materialised: the truncated
    // key bytes fail the 1/2/4/8 InternerKey check and the refusal is a
    // typed ShamirDbError, with no allocation proportional to 2^32-1.
    const c = bin32KeyU32max(SEEDS[0]);
    const outcome = run(c.bytes);
    expect(outcome, diag(c, outcome)).toBe('typed');
    const before = process.memoryUsage();
    for (let i = 0; i < 2000; i++) run(c.bytes);
    const after = process.memoryUsage();
    const heapGrowth = after.heapUsed - before.heapUsed;
    const abGrowth = after.arrayBuffers - before.arrayBuffers;
    expect(heapGrowth, `heapUsed grew ${heapGrowth} over 2000 bin32-u32max refusals`)
      .toBeLessThan(8 * 1024 * 1024);
    // heapUsed does not cover ArrayBuffer/Buffer allocations.
    expect(abGrowth, `arrayBuffers grew ${abGrowth} over 2000 bin32-u32max refusals`)
      .toBeLessThan(8 * 1024 * 1024);
  }, 2000);

  it('producer fixmap count rewritten to 2^32-1 is REFUSED with a typed error', () => {
    // readMapLen validates the declared count against the remaining bytes,
    // so the u32max count is refused before the loop instead of silently
    // underflowing to a negative bound and returning an empty map.
    const c = u32maxInflation(SEEDS[0]);
    const outcome = run(c.bytes);
    expect(outcome, diag(c, outcome)).toBe('typed');
  }, 2000);

  it('producer-encoded deep nesting (2000) stays ok-or-typed', () => {
    // Built iteratively and encoded by the real producer. Deeper synthetic
    // seeds (40k+) were removed: encodeRecordIdMsgpack itself recurses per
    // level and exhausts the stack long before such depth, so they cannot
    // be producer-generated and must not be hand-assembled. NOTE: since the
    // decoder enforces MAX_DECODE_DEPTH (=128), this input is now expected
    // to be TYPED-refused, which expectSafe still accepts.
    let v: Record<string, WireValue> = { a: 0 };
    for (let i = 0; i < 2000; i++) v = { a: v as unknown as WireValue };
    const bytes = encodeRecordIdMsgpack(v, makeRegistry().getOrCreate(DB, REPOS[0]));
    const c: MutCase = { label: 'producer-nest-2000', bytes, offset: 0, byte: bytes[0] };
    expectSafe(c, timed(c, run));
  }, 2000);
});

describe('hand-built deep-nesting bytes (no producer encoder)', () => {
  /** Assemble bytes iteratively: fixarray-wrapped scalar at DEPTH levels. */
  function deepArrayBytes(depth: number): Uint8Array {
    // 4 root bytes (fixmap header + bin8 key) + DEPTH array markers + 1
    // innermost scalar byte. The last marker sits at index depth + 3, the
    // scalar at index depth + 4 — so the buffer must be depth + 5 long or
    // the scalar write would overwrite the deepest array marker.
    const bytes = new Uint8Array(depth + 5);
    bytes[0] = 0x81; // fixmap, 1 entry
    bytes[1] = 0xc4; bytes[2] = 0x01; bytes[3] = 0x01; // bin8 key = id 1 ('a')
    for (let i = 0; i < depth; i++) bytes[4 + i] = 0x91; // fixarray, 1 element
    bytes[bytes.length - 1] = 0x01; // innermost fixint
    return bytes;
  }

  /**
   * Id-keyed root map whose value contains WRAPPERS alternating array/map
   * containers around one innermost fixint. The root record header
   * (fixmap + bin8 key = 4 bytes) is FRAMING and does not count as a
   * level: `decodeIdKeyedRecord` enters the root map at depth 0 and hands
   * its value to `skipMsgpackValue` at that same depth. Each wrapper is
   * exactly one nesting level inside the scanner, which increments the
   * depth per wrapper and refuses (typed) before recursing once a level
   * exceeds MAX_DECODE_DEPTH (= 128). The innermost scalar therefore sits
   * at depth WRAPPERS, so exactly 128 wrappers are accepted and 129 are
   * refused.
   */
  function mixedDepthBytes(wrappers: number): Uint8Array {
    // Innermost scalar first, then wrap from the inside out.
    const parts: number[] = [0x01];
    for (let i = wrappers - 1; i >= 0; i--) {
      if (i % 2 === 0) {
        parts.unshift(0x91); // fixarray, 1 element
      } else {
        parts.unshift(0x81, 0x01); // fixmap, 1 entry: fixint key + value
      }
    }
    const bytes = new Uint8Array(4 + parts.length);
    bytes[0] = 0x81; // fixmap, 1 entry (root framing — not a level)
    bytes[1] = 0xc4; bytes[2] = 0x01; bytes[3] = 0x01; // bin8 key = id 1 ('a')
    bytes.set(parts, 4);
    return bytes;
  }

  /** Assemble bytes iteratively: nested id-keyed maps at DEPTH levels. */
  function deepMapBytes(depth: number): Uint8Array {
    const bytes = new Uint8Array(4 * depth + 1);
    for (let i = 0; i < depth; i++) {
      const o = 4 * i;
      bytes[o] = 0x81; // fixmap, 1 entry
      bytes[o + 1] = 0xc4; bytes[o + 2] = 0x01; bytes[o + 3] = 0x01; // bin8 key id 1
    }
    bytes[bytes.length - 1] = 0x01; // innermost scalar value
    return bytes;
  }

  it('200000-deep ARRAY nesting: TYPED ShamirDbError specifically (never RangeError/stack overflow)', () => {
    const bytes = deepArrayBytes(200_000);
    expect(run(bytes)).toBe('typed');
  }, 2000);

  it('200000-deep MAP nesting: TYPED ShamirDbError specifically (never RangeError/stack overflow)', () => {
    const bytes = deepMapBytes(200_000);
    expect(run(bytes)).toBe('typed');
  }, 2000);

  it('mixed-depth boundary: exactly 128 alternating array/map wrappers inside the root map are ACCEPTED', () => {
    // Counting (see mixedDepthBytes): the 4-byte root record header is
    // framing; each wrapper is one scanner level, innermost scalar at
    // depth 128 = MAX_DECODE_DEPTH — accepted, not refused.
    expect(run(mixedDepthBytes(128))).toBe('ok');
  }, 2000);

  it('mixed-depth boundary: 129 alternating array/map wrappers are TYPED-refused', () => {
    // One level past the boundary: the refusal happens in
    // `skipMsgpackValueInner` BEFORE the unsafe recursion, as a typed
    // ShamirDbError (harness maps only ShamirDbError — an untyped throw
    // would surface as `UNTYPED:...` here).
    expect(run(mixedDepthBytes(129))).toBe('typed');
  }, 2000);

  it('valid producer record + 1 appended byte: TYPED refusal (full-consumption check)', () => {
    const seed = SEEDS[0];
    const bytes = new Uint8Array(seed.length + 1);
    bytes.set(seed, 0);
    bytes[bytes.length - 1] = 0x01;
    const c: MutCase = { label: 'trailing-byte', bytes, offset: seed.length, byte: 0x01 };
    expect(run(c.bytes), diag(c, 'trailing byte silently accepted')).toBe('typed');
    // And the unmodified seed is still accepted (round-trip preserved).
    expect(run(seed)).toBe('ok');
  }, 2000);
});

describe('encodeRecordIdMsgpack round-trip', () => {
  it('accepted producer seeds round-trip as DECODED VALUES', () => {
    for (let i = 0; i < SEEDS.length; i++) {
      const expected = producerRecord(new XorShift128(SEED_IDS[i]));
      const result: QueryResult = {
        records: [SEEDS[i] as unknown as Record<string, WireValue>],
      };
      const response: BatchResponse = {
        id: 0,
        results: { r: result },
        execution_plan: [],
        execution_time_us: 0,
      };
      const out = deinternResponse(makeRegistry(), DB, response, REPOS);
      const got = out.results.r.records[0];
      expect(deepEq(got, expected), `seed${i}: got=${JSON.stringify(got)}`).toBe(true);
    }
  }, 2000);
});

/** Structural equality over the small scalar/array shapes produced here. */
function deepEq(a: unknown, b: unknown): boolean {
  if (a === b) return true;
  if (Array.isArray(a) && Array.isArray(b)) {
    return a.length === b.length && a.every((v, i) => deepEq(v, b[i]));
  }
  if (a !== null && b !== null && typeof a === 'object' && typeof b === 'object') {
    const ka = Object.keys(a as object);
    const kb = Object.keys(b as object);
    return (
      ka.length === kb.length &&
      ka.every((k) => deepEq((a as Record<string, unknown>)[k], (b as Record<string, unknown>)[k]))
    );
  }
  return false;
}
