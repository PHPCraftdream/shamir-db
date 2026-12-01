/**
 * Drift test for the generated wire dictionary id tables (acceptance item 2).
 *
 * Reads the wire dictionary snapshot by a path relative to THIS test file,
 * regenerates the table module with the pure function `generateIdTables` and
 * asserts byte equality with the committed `ids.gen.ts`; on mismatch the
 * failure message names the regeneration function. It also pins the
 * generator's semantics against the snapshot itself: the variant counts, the
 * contiguous `0..n-1` ids in declaration order, the `Ping` / `Status` anchors
 * and every `unit` flag against the snapshot's `shape`.
 *
 * A mutated deep copy of the snapshot (one variant removed) must make the
 * generator output differ from the committed file, so the equality check
 * above cannot pass vacuously.
 */

import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

import { generateIdTables } from '../generate-ids.js';
import { DB_REQUEST_COUNT, DB_REQUEST_IDS, DB_RESPONSE_COUNT, DB_RESPONSE_IDS } from '../ids.gen.js';

/** The part of the snapshot the generator reads. */
interface SnapshotVariant {
  readonly name: string;
  readonly wire: string;
  readonly shape: string;
}

interface Snapshot {
  readonly roots: readonly string[];
  readonly types: Record<string, { readonly kind: string; readonly variants: readonly SnapshotVariant[] }>;
}

const snapshotUrl = new URL(
  '../../../../../../../../../docs/guide-docs/client-server-protocol-spec/wire-dictionary.json',
  import.meta.url,
);
const committedUrl = new URL('../ids.gen.ts', import.meta.url);

const snapshot = JSON.parse(readFileSync(snapshotUrl, 'utf8')) as Snapshot;
const committed = readFileSync(committedUrl, 'utf8');

const ROOTS = [
  {
    root: 'DbRequest',
    table: DB_REQUEST_IDS,
    count: DB_REQUEST_COUNT,
  },
  {
    root: 'DbResponse',
    table: DB_RESPONSE_IDS,
    count: DB_RESPONSE_COUNT,
  },
] as const;

function snapshotVariants(root: string): readonly SnapshotVariant[] {
  const variants = snapshot.types[root]?.variants;
  if (!Array.isArray(variants)) {
    throw new Error(`snapshot has no variants list for root ${root}`);
  }
  return variants;
}

/** Index of the first differing character of two strings, for the failure message. */
function firstDifference(a: string, b: string): number {
  const limit = Math.min(a.length, b.length);
  for (let i = 0; i < limit; i += 1) {
    if (a[i] !== b[i]) {
      return i;
    }
  }
  return limit;
}

describe('wire dictionary id tables drift', () => {
  it('regenerating from the snapshot reproduces the committed ids.gen.ts exactly', () => {
    const generated = generateIdTables(snapshot);
    if (generated !== committed) {
      const at = firstDifference(generated, committed);
      throw new Error(
        `ids.gen.ts has drifted from the wire dictionary snapshot (first difference at character ${at}); ` +
          `regenerate the committed file with generateIdTables(snapshot) from generate-ids.ts; ` +
          `generated length ${generated.length}, committed length ${committed.length}`,
      );
    }
    expect(generated).toBe(committed);
  });

  it('the generated output of a mutated snapshot copy differs from the committed file', () => {
    // A genuine deep copy: nested variant objects must not stay shared with
    // `snapshot`, so the mutation below cannot touch the parsed original.
    const mutated: Snapshot = JSON.parse(JSON.stringify(snapshot)) as Snapshot;
    const requestVariants = [...mutated.types['DbRequest']!.variants];
    mutated.types['DbRequest'] = { ...mutated.types['DbRequest']!, variants: requestVariants.slice(1) };
    expect(mutated.types['DbRequest'].variants.length).toBe(DB_REQUEST_COUNT - 1);
    expect(generateIdTables(mutated)).not.toBe(committed);
  });

  for (const { root, table, count } of ROOTS) {
    const variants = snapshotVariants(root);

    it(`the ${root} table holds exactly the variants of the snapshot, in declaration order`, () => {
      expect(Object.keys(table)).toEqual(variants.map((variant) => variant.wire));
      expect(Object.keys(table).length).toBe(count);
      expect(variants.length).toBe(count);
    });

    it(`the ${root} ids are exactly 0..n-1 in declaration order`, () => {
      const entries = Object.entries(table);
      entries.forEach(([wire, info], id) => {
        expect([wire, info.id, info.rust]).toEqual([variants[id]!.wire, id, variants[id]!.name]);
      });
    });

    it(`every ${root} unit flag equals the snapshot shape`, () => {
      Object.entries(table).forEach(([wire, info], id) => {
        expect(info.unit, `${root}.${wire}`).toBe(variants[id]!.shape === 'unit');
      });
    });
  }

  it('Ping is id 0 and unit', () => {
    expect(DB_REQUEST_IDS['ping']).toEqual({ id: 0, unit: true, rust: 'Ping' });
  });

  it('Status is id 21 and unit', () => {
    expect(DB_REQUEST_IDS['status']).toEqual({ id: 21, unit: true, rust: 'Status' });
  });
});
