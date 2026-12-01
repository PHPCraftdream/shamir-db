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
import {
  DB_REQUEST_COUNT,
  DB_REQUEST_IDS,
  DB_REQUEST_PAYLOAD_FIELDS,
  DB_RESPONSE_COUNT,
  DB_RESPONSE_IDS,
  DB_RESPONSE_PAYLOAD_FIELDS,
} from '../ids.gen.js';

/** The part of the snapshot the generator reads. */
interface SnapshotVariant {
  readonly name: string;
  readonly wire: string;
  readonly shape: string;
  readonly fields?: readonly {
    readonly wire: string;
    readonly type: string;
    readonly serde?: readonly { readonly name: string; readonly value?: string }[];
  }[];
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
    payload: DB_REQUEST_PAYLOAD_FIELDS,
  },
  {
    root: 'DbResponse',
    table: DB_RESPONSE_IDS,
    count: DB_RESPONSE_COUNT,
    payload: DB_RESPONSE_PAYLOAD_FIELDS,
  },
] as const;

/** One row of a generated payload field table. */
interface PayloadFieldRow {
  readonly index: number;
  readonly wire: string;
  readonly type: string;
  readonly option: boolean;
  readonly serde: readonly (readonly [string] | readonly [string, string])[];
}

/**
 * The INDEPENDENT restatement of the terminal-variant rule (the oracle the
 * generated table is held against): a struct variant is in the terminal slice
 * exactly when it has at least one field and every field is terminal — bool,
 * an unsigned or signed integer, `String`, `Vec<u8>` in its serde_bytes bin
 * form, `Option` of one of those, or `Vec<String>`.
 */
function terminalVariants(root: string): readonly string[] {
  const selected: string[] = [];
  for (const variant of snapshotVariants(root)) {
    if (variant.shape !== 'struct' || !variant.fields || variant.fields.length === 0) {
      continue;
    }
    const allTerminal = variant.fields.every((field) => terminalTag(field) !== undefined);
    if (allTerminal) {
      selected.push(variant.wire);
    }
  }
  return selected;
}

/** The independent terminal tag of one snapshot field, or undefined. */
function terminalTag(field: NonNullable<SnapshotVariant['fields']>[number]): string | undefined {
  const option = /^Option<(.+)>$/.exec(field.type);
  if (option !== null) {
    return terminalTag({ wire: field.wire, type: option[1]!, serde: field.serde });
  }
  if (field.type === 'bool' || field.type === 'String' || field.type === 'Vec<String>') {
    return field.type === 'String' ? 'string' : field.type === 'bool' ? 'bool' : 'string-array';
  }
  if (/^[ui](8|16|32|64)$/.test(field.type)) {
    return field.type;
  }
  if (field.type === 'Vec<u8>') {
    const withFact = (field.serde ?? []).find((fact) => fact.name === 'with');
    return withFact !== undefined && withFact.value === 'serde_bytes' ? 'bytes' : undefined;
  }
  return undefined;
}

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

  it('a mutated snapshot copy with a removed terminal variant also drifts', () => {
    const mutated: Snapshot = JSON.parse(JSON.stringify(snapshot)) as Snapshot;
    const variants = [...mutated.types['DbResponse']!.variants];
    mutated.types['DbResponse'] = { ...mutated.types['DbResponse']!, variants: variants.filter((v) => v.wire !== 'error') };
    expect(generateIdTables(mutated)).not.toBe(committed);
  });

  it('a mutated terminal field type also drifts', () => {
    const mutated: Snapshot = JSON.parse(JSON.stringify(snapshot)) as Snapshot;
    const variant = mutated.types['DbRequest']!.variants.find((v) => v.wire === 'tx_rollback')!;
    (variant.fields![1] as { type: string }).type = 'u32';
    expect(generateIdTables(mutated)).not.toBe(committed);
  });

  it('serde facts on fields of an excluded MIXED variant do not trigger or change the output', () => {
    // Control: `tx_commit` is a mixed variant (non-terminal `error` field),
    // so it is excluded from the payload table before any serde validation.
    // Adding the facts the generator fail-closes on to its TERMINAL field
    // must neither throw nor alter the generated text.
    const mutated: Snapshot = JSON.parse(JSON.stringify(snapshot)) as Snapshot;
    const variant = mutated.types['DbRequest']!.variants.find((v) => v.wire === 'tx_commit')!;
    expect(variant.shape).toBe('struct');
    expect(variant.fields!.some((field) => terminalTag(field) === undefined)).toBe(true);
    const terminalField = variant.fields!.find((field) => terminalTag(field) !== undefined)!;
    (terminalField as unknown as { serde: { name: string; value?: string }[] }).serde = [
      { name: 'default' },
      { name: 'skip_serializing_if', value: 'Option::is_none' },
      { name: 'deserialize_with', value: 'de_some' },
    ];
    expect(generateIdTables(mutated)).toBe(committed);
  });

  for (const { root, payload } of ROOTS) {
    const variants = snapshotVariants(root);

    it(`the ${root} payload table covers exactly the terminal-only variants, in declaration order`, () => {
      expect(Object.keys(payload)).toEqual(terminalVariants(root));
    });

    it(`every ${root} payload table row has index 0..n-1, the snapshot wire name and the Option flag`, () => {
      for (const [wire, rows] of Object.entries(payload)) {
        const variant = variants.find((candidate) => candidate.wire === wire)!;
        expect(variant).toBeDefined();
        const fields = variant.fields!;
        expect(rows.length, wire).toBe(fields.length);
        (rows as unknown as readonly PayloadFieldRow[]).forEach((row, index) => {
          expect(row.index, `${wire}[${index}]`).toBe(index);
          expect(row.wire, `${wire}[${index}]`).toBe(fields[index]!.wire);
          expect(/^Option<.+>$/.test(fields[index]!.type), `${wire}[${index}].option`).toBe(row.option);
          const expectedSerde = (fields[index]!.serde ?? []).map((fact) =>
            fact.value === undefined ? [fact.name] : [fact.name, fact.value],
          );
          expect(row.serde, `${wire}[${index}].serde`).toEqual(expectedSerde);
        });
      }
    });
  }
});
