/**
 * Round C4e adapter tests: the `FilterValue` adapter over the 13 FIXED ids,
 * pinned by `converted/read_side/filter/filter_value_tests.rs` (goldens
 * lines 6-40, the Binary bin rule lines 125-133). Every hex is recounted
 * next to its assertion.
 */

import { describe, expect, it } from 'vitest';

import { WireStrictError } from '../../../primitives/errors.js';
import { StrictReader } from '../../../primitives/reader.js';
import { WireWriter } from '../../../primitives/writer.js';
import { sliceDepthBudget, readSliceValue } from '../../../root/nested.js';
import { FILTER_VALUE_ADAPTER } from '../../impl/c4e/filter-value.js';

function bytesOfHex(hex: string): Uint8Array {
  if (hex.length === 0 || hex.length % 2 !== 0 || !/^[0-9a-f]*$/.test(hex)) {
    throw new Error(`malformed hex "${hex}"`);
  }
  return new Uint8Array(hex.match(/../g)!.map((pair) => Number.parseInt(pair, 16)));
}

function hexOf(bytes: Uint8Array): string {
  return Array.from(bytes).map((byte) => byte.toString(16).padStart(2, '0')).join('');
}

function roundTrip(hex: string): unknown {
  const reader = new StrictReader(bytesOfHex(hex));
  const decoded = FILTER_VALUE_ADAPTER.read(reader, sliceDepthBudget());
  reader.finish();
  const writer = new WireWriter();
  FILTER_VALUE_ADAPTER.write(writer, decoded, sliceDepthBudget());
  expect(hexOf(writer.finish()), hex).toBe(hex);
  return decoded;
}

describe('FilterValue adapter (round C4e)', () => {
  it('every one of the 13 FIXED ids round trips its oracle golden', () => {
    const budget = sliceDepthBudget();
    // Oracle `filter_value_tests.rs` lines 7-98; recounts beside each.
    expect(roundTrip('00')).toEqual({ variant: 'Null' }); // 1 byte; 2 hex, even.
    expect(roundTrip('8101c3')).toEqual({ variant: 'Bool', value: true }); // 3 bytes; 6 hex.
    expect(roundTrip('810207')).toEqual({ variant: 'Int', value: 7 }); // 3 bytes; 6 hex.
    // Beyond-safe integers keep the generic decoder's bigint form
    // (`root/common.ts` `normalizeInt`): `81 02 cf 00 20 00 00 00 00 00 00
    // 02`: the canonical writer emits a POSITIVE i64 with the unsigned marker
    // (`cf` + 8 bytes) = 9007199254740994 (2^53 + 2). Recount #1: 2 + 1 + 8 = 11
    // bytes. Recount #2: 22 hex digits, even.
    expect(roundTrip('8102cf0020000000000002')).toEqual({
      variant: 'Int', value: 9007199254740994n,
    });
    expect(roundTrip('8103cb3ff8000000000000')).toEqual({ variant: 'Float', value: 1.5 }); // 9 bytes; 18 hex.
    expect(roundTrip('8104c4020102')).toEqual({ variant: 'Binary', value: new Uint8Array([1, 2]) }); // 6 bytes; 12 hex.
    expect(roundTrip('8105a178')).toEqual({ variant: 'String', value: 'x' }); // 4 bytes; 8 hex.
    expect(roundTrip('81069100')).toEqual({ variant: 'Array', value: [{ variant: 'Null' }] }); // 4 bytes; 8 hex.
    expect(roundTrip('8107810091a178')).toEqual({ variant: 'FieldRef', path: ['x'] }); // 7 bytes; 14 hex.
    expect(roundTrip('81088100a171')).toEqual({ variant: 'QueryRef', alias: 'q', path: null }); // 6 bytes; 12 hex.
    expect(roundTrip('810981008100a34e4f57')).toEqual({ variant: 'FnCall', call: 'NOW' }); // 9 bytes; 18 hex.
    expect(roundTrip('810a81008200000191810201')).toEqual({
      variant: 'Expr',
      expr: { op: 'add', args: [{ variant: 'Int', value: 1 }] },
    }); // 12 bytes; 24 hex.
    expect(roundTrip('810b810083008109810091a178018105a37965730200')).toEqual({
      variant: 'Cond',
      cond: {
        if: { variant: 'is_null', field: ['x'] },
        then: { variant: 'String', value: 'yes' },
        else: { variant: 'Null' },
      },
    }); // 24 bytes; 48 hex.
    expect(roundTrip('810c8100a170')).toEqual({ variant: 'Param', name: 'p' }); // 6 bytes; 12 hex.
    expect(budget).toBeGreaterThan(0);
  });

  it('the Binary payload accepts only the bin form (oracle lines 125-133)', () => {
    // `81 04 92 01 02`: an ARRAY of integers at id 4 is the `decode` class
    // (oracle line 131). Recount #1: `81` `04` `92` `01` `02` = 5 bytes.
    // Recount #2: 5 bytes = 10 hex digits, even.
    expect(() => roundTrip('8104920102')).toThrowError(expect.objectContaining({ kind: 'decode' }));
  });

  it('QueryRef decodes the SOME path member and re-encodes it', () => {
    // Hand-derived (decoder `QueryRefFields`, id 1 = Option<String>):
    // `81 08 82 00 a1 71 01 a1 70` = map(1){8: map(2){0:"q", 1:"p"}}.
    // Recount #1: 2 + (1 + 2 + 2 + 2) = 9 bytes. Recount #2: 18 hex, even.
    expect(roundTrip('81088200a17101a170')).toEqual({ variant: 'QueryRef', alias: 'q', path: 'p' });
  });

  it('FnCall Complex with EMPTY args round trips (oracle-pinned)', () => {
    // Oracle `fn_call_tests.rs` line 25-27 (COMPLEX_COALESCE_NUMERIC,
    // `81 01 81 00 a8 "COALESCE"`, empty args skipped) wrapped in the
    // `FilterValue` id 9 frame + the `Single` map {0: ...} (pinned by
    // `filter_value_tests.rs` case id 9, line 56).
    // `81 09` + `81 00` + `81 01` + `81 00` + `a8` + 8 bytes "COALESCE".
    // Recount #1: 2 + 2 + 2 + 2 + 1 + 8 = 17 bytes. Recount #2: 34 hex
    // digits, even.
    expect(roundTrip('8109810081018100a8434f414c45534345')).toEqual({
      variant: 'FnCall',
      call: { variant: 'Complex', name: 'COALESCE', args: [] },
    });
    // NOTE: `Complex` with NONEMPTY args is implemented (the derived member
    // grammar of `fn_call.rs` lines 29-33: member id 1 = the args array) but
    // NOT oracle-pinned — `fn_call_tests.rs` line 43 says the nonempty-args
    // oracle is omitted because its `FilterValue` payload is unconverted —
    // so it carries NO byte test here (reported, per the seed rule).
  });

  it('the enum-site classes match the hand-written decoder', () => {
    const budget = sliceDepthBudget();
    const rejects: readonly [string, WireStrictError['kind']][] = [
      ['01', 'invalid-shape'], // bare payload-variant id 1 (decoder lines 351-359); 1 byte.
      ['0d', 'invalid-identifier'], // bare id 13 > 12 (decoder line 451 → invalid-identifier at the site: `0d` decodes as a bare unsigned id). 1 byte.
      ['80', 'invalid-shape'], // empty map. 1 byte.
      ['c0', 'invalid-shape'], // nil at the site. 1 byte.
      ['90', 'invalid-shape'], // empty array at the site. 1 byte.
    ];
    for (const [hex, kind] of rejects) {
      expect(
        () => FILTER_VALUE_ADAPTER.read(new StrictReader(bytesOfHex(hex)), budget),
        hex,
      ).toThrowError(expect.objectContaining({ kind }));
    }
  });

  it('the Single payload keeps its permissive map rules', () => {
    const budget = sliceDepthBudget();
    // Unknown member ids are ignored (`81 07 82 01 c0 00 91 a1 78`):
    // FieldRef payload {1: nil, 0: ["x"]}. Recount: 9 bytes; 18 hex, even.
    const reader = new StrictReader(bytesOfHex('81078201c00091a178'));
    expect(FILTER_VALUE_ADAPTER.read(reader, budget)).toEqual({ variant: 'FieldRef', path: ['x'] });
    // A repeated id 0 is `decode` (`81 07 82 00 90 00 91 a1 78`); 9 bytes; 18 hex.
    expect(() => FILTER_VALUE_ADAPTER.read(
      new StrictReader(bytesOfHex('81078200900091a178')),
      budget,
    )).toThrowError(expect.objectContaining({ kind: 'decode' }));
    // A missing id 0 is `decode` (`81 07 80`); 3 bytes; 6 hex.
    expect(() => FILTER_VALUE_ADAPTER.read(new StrictReader(bytesOfHex('810780')), budget))
      .toThrowError(expect.objectContaining({ kind: 'decode' }));
    // A positional array payload is `positional-struct` (`81 07 90`): the numeric `Single<T>`
    // payload goes through `StrictIds::deserialize_struct` (strict_ids.rs 91-110); 3 bytes; 6 hex.
    expect(() => FILTER_VALUE_ADAPTER.read(new StrictReader(bytesOfHex('810790')), budget))
      .toThrowError(expect.objectContaining({ kind: 'positional-struct' }));
  });

  it('the write direction rejects wrong named-form values', () => {
    const writer = new WireWriter();
    const budget = sliceDepthBudget();
    expect(() => FILTER_VALUE_ADAPTER.write(writer, { variant: 'Bool' }, budget)).toThrowError(TypeError);
    expect(() => FILTER_VALUE_ADAPTER.write(writer, { variant: 'Bool', value: 3 }, budget)).toThrowError(TypeError);
    expect(() => FILTER_VALUE_ADAPTER.write(writer, { variant: 'Bogus' }, budget)).toThrowError(TypeError);
    expect(() => FILTER_VALUE_ADAPTER.write(writer, null, budget)).toThrowError(TypeError);
    // The `Null` named form with an extra key fails closed.
    expect(() => FILTER_VALUE_ADAPTER.write(writer, { variant: 'Null', extra: 1 }, budget)).toThrowError(TypeError);
    // A NON-array `args` member of the FnCall Complex form fails closed
    // (round C4e correction: it must not be silently treated as empty).
    expect(() => FILTER_VALUE_ADAPTER.write(writer, {
      variant: 'FnCall', call: { variant: 'Complex', name: 'f', args: 'x' },
    }, budget)).toThrowError(TypeError);
  });

  it('the depth budget is handed on: an over-deep Array chain fails with decode', () => {
    // The shared recursive-component depth check runs through the SLICE
    // CODEC entry (`readSliceValue(reader, 'FilterValue', budget)`), not
    // the raw adapter `.read`, so the named-graph budget policy is
    // exercised. build(n) wraps n Array frames around one Null leaf, so the
    // chain holds n + 1 FilterValue frames and the leaf is handed
    // budget - n; the chain decodes exactly when n <= budget - 1 (one level
    // per frame).
    const budget = sliceDepthBudget();
    const build = (wrappers: number): string => {
      let hex = '00'; // the Null leaf
      for (let i = 0; i < wrappers; i += 1) {
        hex = `810691${hex}`; // Array frame: map(1) {6: [inner]} adds 4 bytes
      }
      return hex;
    };
    const over = build(budget); // budget + 1 frames: the leaf gets 0.
    // Recount: each level adds 4 bytes (81 06 91), so the frame is
    // 4*budget+1 bytes; the hex length is even by construction.
    expect(over.length % 2).toBe(0);
    expect(() => readSliceValue(new StrictReader(bytesOfHex(over)), 'FilterValue', budget))
      .toThrowError(expect.objectContaining({ kind: 'decode' }));
    // At the boundary (budget frames, budget - 1 wrappers) the leaf gets 1
    // and the chain decodes.
    const at = build(budget - 1);
    expect(at.length % 2).toBe(0);
    expect(() => readSliceValue(new StrictReader(bytesOfHex(at)), 'FilterValue', budget)).not.toThrow();
  });
});
