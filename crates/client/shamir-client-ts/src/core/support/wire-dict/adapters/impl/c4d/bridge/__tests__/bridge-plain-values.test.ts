/**
 * A value that would be sent as another one (a `Date`, `Map`, `Set` or other
 * built-in, an object with `toJSON`, a class instance without own members) is
 * refused wherever a value is lowered.
 */

import { describe, expect, it } from 'vitest';

import '../../../../../root/request.js';
import { lowerDbRequest } from '../db-bridge.js';
import { filter } from '../../../../../../../builders/read/filter.js';
import { Query } from '../../../../../../../builders/read/query.js';
import { insert, update, upsert } from '../../../../../../../builders/write/write.js';
import { addSchemaRule, field } from '../../../../../../../builders/ddl/index.js';
import { DictionaryCache, RepoDictionaryScope } from '../../../../../../dictionary/dictionary-cache.js';

import type { BridgeDictionary } from '../lower-schema.js';

function scope(): BridgeDictionary {
  const cache = new DictionaryCache();
  cache.applySnapshots([
    {
      database: 'db',
      repo: 'main',
      incarnation: new Uint8Array(16),
      watermark: 9n,
      complete: true,
      entries: [
        [1n, 'a'],
        [2n, 'b'],
        [3n, 'f64'],
      ],
    },
  ]);
  return new RepoDictionaryScope(cache, 'db', 'main') as unknown as BridgeDictionary;
}

type Lowered = { batch: { queries: Record<string, { op: Record<string, unknown> }> } };

const lowered = (op: object): Record<string, unknown> => {
  const request = lowerDbRequest(
    { op: 'execute', query_version: 5, db: 'db', batch: { id: 1, queries: { s: op } } },
    { dictionary: scope() },
  ) as unknown as Lowered;
  return request.batch.queries['0']!.op;
};

class Hidden {
  #cents = 5;
  get cents(): number {
    return this.#cents;
  }
}

const ODD: readonly unknown[] = [
  new Date(0), new Map([['a', 1]]), new Set([1]), new Float32Array(1), /a/, new Hidden(),
  { toJSON: () => 'x' },
];

const SLOTS: readonly (readonly [string, (value: never) => object])[] = [
  ['an insert row', (value) => insert('t', { a: value })],
  ['a list in an insert row', (value) => insert('t', { a: [value] })],
  ['update set', (value) => update('t').set({ a: value }).build()],
  ['an upsert value', (value) => upsert('t', { a: 1 }, { b: value })],
  ['a filter literal', (value) => Query.from('t').where(filter.eq('a', value)).build()],
  ['a schema default', (value) => addSchemaRule('t', field(['a']).default(value).build())],
];

describe('bridge: a value that is no plain value', () => {
  it.each(SLOTS)('is refused in %s', (_slot, make) => {
    for (const value of ODD) {
      expect(() => lowered(make(value as never))).toThrow(/plain objects only/);
    }
  });

  it('a function is not sent as an empty map', () => {
    expect(() => lowered(insert('t', { a: (() => 1) as never }))).toThrow(/plain objects only/);
  });

  it('a class instance with own members is sent as its members', () => {
    class Point {
      b = 1;
    }
    expect(lowered(insert('t', { a: new Point() as never }))).toEqual(lowered(insert('t', { a: { b: 1 } })));
  });

  it('a record with a field named f64 stays a record', () => {
    const [row] = lowered(insert('t', { f64: 2, a: 1 }))['records_idmsgpack'] as Uint8Array[];
    // A two-entry map, not the float 2.
    expect(row![0]).toBe(0x82);
  });

  it('a record whose only field is f64 stays a record', () => {
    const [row] = lowered(insert('t', { f64: 2 }))['records_idmsgpack'] as Uint8Array[];
    expect(row![0]).toBe(0x81);
    const [nested] = lowered(insert('t', { a: { f64: 2 } }))['records_idmsgpack'] as Uint8Array[];
    // A one-entry map under `a`: fixmap, key bin, fixmap, not the marker cb.
    expect(nested![0]).toBe(0x81);
    expect(nested!.includes(0xcb)).toBe(false);
  });
});
