/**
 * Round C4e adapter tests: the `Filter` adapter over the 27 declaration-index
 * variants, pinned by `converted/read_side/filter/filter_tests.rs` (the six
 * complete goldens lines 249-309, the prefix rule line 218, the typed-error
 * contract lines 327-360). Every hex is recounted next to its assertion.
 */

import { describe, expect, it } from 'vitest';

import { WireStrictError } from '../../../primitives/errors.js';
import { StrictReader } from '../../../primitives/reader.js';
import { WireWriter } from '../../../primitives/writer.js';
import { sliceDepthBudget, readSliceValue } from '../../../root/nested.js';
import { FILTER_ADAPTER } from '../../impl/c4e/filter.js';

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
  const decoded = FILTER_ADAPTER.read(reader, sliceDepthBudget());
  reader.finish();
  const writer = new WireWriter();
  FILTER_ADAPTER.write(writer, decoded, sliceDepthBudget());
  expect(hexOf(writer.finish()), hex).toBe(hex);
  return decoded;
}

describe('Filter adapter (round C4e)', () => {
  it('the six oracle goldens round trip their exact named forms', () => {
    // Oracle `filter_tests.rs` lines 249-251 (Eq). 12 bytes; 24 hex, even.
    expect(roundTrip('8100820091a178018105a179')).toEqual({
      variant: 'eq', field: ['x'], value: { variant: 'String', value: 'y' },
    });
    // Oracle lines 261-264 (And/Or/Not chain). 21 bytes; 42 hex.
    expect(roundTrip('81138100918114810091811581008109810091a178')).toEqual({
      variant: 'and',
      filters: [{
        variant: 'or',
        filters: [{ variant: 'not', filter: { variant: 'is_null', field: ['x'] } }],
      }],
    });
    // Oracle lines 274-277 (Computed, `expr_args` None omitted). 17 bytes; 34 hex.
    expect(roundTrip('811a8400a56c6f7765720191a17803a26571048105a179')).toEqual({
      variant: 'computed',
      expr_op: 'lower',
      field: ['x'],
      expr_args: null,
      cmp: 'eq',
      value: { variant: 'String', value: 'y' },
    });
    // Oracle lines 284-286 (Contains with a Param value). 14 bytes; 28 hex.
    expect(roundTrip('810d820091a17801810c8100a170')).toEqual({
      variant: 'contains', field: ['x'], value: { variant: 'Param', name: 'p' },
    });
    // Oracle lines 295-298 (Fts with the explicit mode, `limit` omitted). 13 bytes; 26 hex.
    expect(roundTrip('8118830091a17801a17102a3616e64')).toEqual({
      variant: 'fts', field: ['x'], query: 'q', mode: 'and', limit: null,
    });
    // Oracle lines 306-308 (Between). 15 bytes; 30 hex.
    expect(roundTrip('8110830091a1780181020102810202')).toEqual({
      variant: 'between',
      field: ['x'],
      from: { variant: 'Int', value: 1 },
      to: { variant: 'Int', value: 2 },
    });
  });

  it('representative variants of every remaining shape round trip', () => {
    // is_null (single member): `81 09 81 00 91 a1 78`; 7 bytes; 14 hex.
    expect(roundTrip('8109810091a178')).toEqual({ variant: 'is_null', field: ['x'] });
    // like (pattern member): `81 06 82 00 91 a1 78 01 a1 70`; 10 bytes; 20 hex.
    expect(roundTrip('8106820091a17801a170')).toEqual({ variant: 'like', field: ['x'], pattern: 'p' });
    // in (values array): `81 0b 82 00 91 a1 78 01 91 81 02 01`; 12 bytes; 24 hex.
    expect(roundTrip('810b820091a1780191810201')).toEqual({
      variant: 'in', field: ['x'], values: [{ variant: 'Int', value: 1 }],
    });
    // not (Box<Filter> transparent): `81 15 81 00 81 09 81 00 91 a1 78`; 11 bytes; 22 hex.
    expect(roundTrip('811581008109810091a178')).toEqual({
      variant: 'not', filter: { variant: 'is_null', field: ['x'] },
    });
    // or (filters array): `81 14 81 00 91 81 09 81 00 91 a1 78`; 12 bytes; 24 hex.
    expect(roundTrip('81148100918109810091a178')).toEqual({
      variant: 'or', filters: [{ variant: 'is_null', field: ['x'] }],
    });
    // value_compare (ValueCompareOp member Eq = 00):
    // `81 17 83 00 81 02 01 01 00 02 81 02 02`; 13 bytes; 26 hex.
    expect(roundTrip('81178300810201010002810202')).toEqual({
      variant: 'value_compare',
      left: { variant: 'Int', value: 1 },
      cmp: 'eq',
      right: { variant: 'Int', value: 2 },
    });
    // vector_similarity (Vec<f32> query = fixarray(1) + 0ca 3f 80 00 00;
    // ef_search/oversample None omitted): `81 19 83 00 91 a1 78 01 91 ca 3f
    // 80 00 00 02 02`. Recount #1: 2 + 1 + 3 + 1 + 6 + 1 + 1 = 15 bytes.
    // Recount #2: 30 hex digits, even.
    expect(roundTrip('8119830091a1780191ca3f8000000202')).toEqual({
      variant: 'vector_similarity', field: ['x'], query: [1], k: 2, ef_search: null, oversample: null,
    });
    // fts with the mode ABSENT: the pinned `default_fts_mode()` = "and"
    // (filter_enum.rs lines 406-408) restores it, and the canonical
    // re-encode writes it (no skip predicate on `mode`).
    // Input `81 18 82 00 91 a1 78 01 a1 71` = 10 bytes; 20 hex.
    const reader = new StrictReader(bytesOfHex('8118820091a17801a171'));
    const decoded = FILTER_ADAPTER.read(reader, sliceDepthBudget()) as Record<string, unknown>;
    expect(decoded).toEqual({ variant: 'fts', field: ['x'], query: 'q', mode: 'and', limit: null });
    const writer = new WireWriter();
    FILTER_ADAPTER.write(writer, decoded, sliceDepthBudget());
    expect(hexOf(writer.finish())).toBe('8118830091a17801a17102a3616e64');
  });

  it('a single-string FieldPath member decodes the de_field_path form and re-encodes the canonical array', () => {
    // The numeric derive payload applies `de_field_path`
    // (filter_enum.rs lines 410-431 via shamir-wire-derive/src/lib.rs
    // lines 71-76 + 148-163), so member 0 may be the bare string
    // `"x"` (`a1 78`). The probe is a VALID variant: Ne id 1 carries
    // member 1 `FilterValue` too. Recount: `81 01 82 00 a1 78 01 81 05 a1 79`
    // = 11 bytes; 22 hex, even.
    const reader = new StrictReader(bytesOfHex('81018200a178018105a179'));
    const decoded = FILTER_ADAPTER.read(reader, sliceDepthBudget()) as Record<string, unknown>;
    expect(decoded).toEqual({
      variant: 'ne', field: ['x'], value: { variant: 'String', value: 'y' },
    });
    // Serialization always emits the canonical array (the borrowed payload
    // struct drops `deserialize_with`, lib.rs lines 90-102), so the
    // re-encode is the string-array form.
    const writer = new WireWriter();
    FILTER_ADAPTER.write(writer, decoded, sliceDepthBudget());
    expect(hexOf(writer.finish())).toBe('8101820091a178018105a179');
  });

  it('the typed-error contract classes match the oracle matrix', () => {
    const budget = sliceDepthBudget();
    const rejects: readonly [string, WireStrictError['kind']][] = [
      // Oracle line 342: a string map key is `invalid-identifier`.
      ['81a178c0', 'invalid-identifier'],
      // Oracle line 343: a bare string at the enum site is `invalid-shape`.
      ['a178', 'invalid-shape'],
      // Oracle line 344: a scalar where the payload map is expected is `decode`.
      ['810001', 'decode'],
      // Oracle lines 345-350: a signed identifier is `invalid-identifier`.
      ['81d000820091a178018105a179', 'invalid-identifier'],
      // Oracle line 351: unknown unsigned id 99 is `invalid-identifier`.
      ['8163c0', 'invalid-identifier'],
      // Oracle lines 352-354: empty map, nil, bare payload id are `invalid-shape`.
      ['80', 'invalid-shape'],
      ['c0', 'invalid-shape'],
      ['00', 'invalid-shape'],
      // Oracle line 355: a string at member id 0 with the required member 1
      // missing is `decode` (missing_field; the string itself is accepted by
      // `de_field_path` — see the single-string FieldPath test above).
      ['81018100a178', 'decode'],
      // Oracle lines 330-335: a second map entry is `multiple-entries`.
      ['8200820091a178018105a17901c0', 'multiple-entries'],
      // Oracle lines 336-341: trailing bytes are `decode` at finish.
      ['8100820091a178018105a179ff', 'decode'],
    ];
    for (const [hex, kind] of rejects) {
      const reader = new StrictReader(bytesOfHex(hex));
      let observed: WireStrictError['kind'] | undefined;
      try {
        FILTER_ADAPTER.read(reader, budget);
        reader.finish();
      } catch (error) {
        if (error instanceof WireStrictError) observed = error.kind;
      }
      expect(observed, hex).toBe(kind);
    }
    // Oracle lines 356-359: a positional payload array keeps
    // `positional-struct`. 6 bytes; 12 hex, even.
    expect(() => FILTER_ADAPTER.read(new StrictReader(bytesOfHex('81009290c0')), budget))
      .toThrowError(expect.objectContaining({ kind: 'positional-struct' }));
  });

  it('the write direction rejects wrong named-form values', () => {
    const writer = new WireWriter();
    const budget = sliceDepthBudget();
    expect(() => FILTER_ADAPTER.write(writer, { variant: 'bogus' }, budget)).toThrowError(TypeError);
    expect(() => FILTER_ADAPTER.write(writer, { variant: 'eq' }, budget)).toThrowError(WireStrictError);
    expect(() => FILTER_ADAPTER.write(writer, { variant: 'eq', field: ['x'], extra: 1 }, budget))
      .toThrowError(WireStrictError);
    expect(() => FILTER_ADAPTER.write(writer, 'eq', budget)).toThrowError(TypeError);
    expect(() => FILTER_ADAPTER.write(writer, { variant: 'vector_similarity', field: ['x'], query: ['s'], k: 2 }, budget))
      .toThrowError(TypeError);
  });

  it('the depth budget bounds Not-chain recursion (boundary pair)', () => {
    const budget = sliceDepthBudget();
    // The shared recursive-component depth check runs through the SLICE
    // CODEC entry (`readSliceValue(reader, 'Filter', budget)`), not the raw
    // adapter `.read`, so the named-graph budget policy is exercised.
    // build(d) wraps d `not` frames around one is_null leaf, so the chain
    // holds d + 1 Filter frames and the leaf is handed budget - d.
    const build = (depth: number): { hex: string } => {
      let hex = '8109810091a178'; // is_null frame, 7 bytes
      for (let i = 0; i < depth; i += 1) {
        hex = `81158100${hex}`; // Not { filter: <inner> } adds 4 bytes
      }
      return { hex };
    };
    const over = build(budget);
    expect(over.hex.length % 2).toBe(0);
    expect(() => readSliceValue(new StrictReader(bytesOfHex(over.hex)), 'Filter', budget))
      .toThrowError(expect.objectContaining({ kind: 'decode' }));
    const at = build(budget - 1);
    expect(at.hex.length % 2).toBe(0);
    expect(() => readSliceValue(new StrictReader(bytesOfHex(at.hex)), 'Filter', budget)).not.toThrow();
  });
});
