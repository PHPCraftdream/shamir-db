/**
 * Drift test for the generated wire dictionary id tables, payload tables and
 * nested slice tables (acceptance items 1 and 4, rounds B2/C2/C3).
 *
 * Reads the wire dictionary snapshot by a path relative to THIS test file,
 * regenerates both generated modules with the pure functions
 * `generateIdTables` / `generateNestedTables` and asserts byte equality with
 * the committed `ids.gen.ts` / `nested.gen.ts`; on mismatch the failure
 * message names the regeneration function. It also pins the generators'
 * semantics against the snapshot itself, recomputed INDEPENDENTLY here: the
 * variant counts, the contiguous `0..n-1` ids in declaration order, the
 * `Ping` / `Status` anchors, every `unit` flag, the payload-variant
 * selection (C3 slice rule: terminal members or nested slice types, plus a
 * newtype over a slice struct), the nested slice tables (unit-enum variant
 * tables, newtype inner tags, struct member tables with `deny_unknown_fields`,
 * indices, flags and pinned serde facts), and the mutated-snapshot controls.
 */

import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

import { generateIdTables } from '../generate-ids.js';
import { generateNestedTables } from '../generate-nested.js';
import {
  DB_REQUEST_COUNT,
  DB_REQUEST_IDS,
  DB_REQUEST_PAYLOAD_FIELDS,
  DB_RESPONSE_COUNT,
  DB_RESPONSE_IDS,
  DB_RESPONSE_PAYLOAD_FIELDS,
} from '../ids.gen.js';
import { SLICE_ENUMS, SLICE_NEWTYPES, SLICE_STRUCTS } from '../nested.gen.js';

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

interface SnapshotType {
  readonly kind?: string;
  readonly verdict?: string;
  readonly impl?: string;
  readonly serde?: readonly { readonly name: string; readonly value?: string }[];
  readonly variants?: readonly SnapshotVariant[];
  readonly fields?: readonly {
    readonly wire: string;
    readonly type: string;
    readonly serde?: readonly { readonly name: string; readonly value?: string }[];
  }[];
}

interface Snapshot {
  readonly roots: readonly string[];
  readonly types: Record<string, SnapshotType>;
}

const snapshotUrl = new URL(
  '../../../../../../../../../docs/guide-docs/client-server-protocol-spec/wire-dictionary.json',
  import.meta.url,
);
const committedIdsUrl = new URL('../ids.gen.ts', import.meta.url);
const committedNestedUrl = new URL('../nested.gen.ts', import.meta.url);

const snapshot = JSON.parse(readFileSync(snapshotUrl, 'utf8')) as Snapshot;
const committedIds = readFileSync(committedIdsUrl, 'utf8');
const committedNested = readFileSync(committedNestedUrl, 'utf8');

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

/** One row of a generated payload/struct field table. */
interface PayloadFieldRow {
  readonly index: number;
  readonly wire: string;
  readonly type: string;
  readonly option: boolean;
  readonly vec?: true;
  readonly dv?: unknown;
  readonly serde: readonly (readonly [string] | readonly [string, string])[];
}

/** Rust-level terminal membership of an unwrapped base type (C2 parity). */
function baseIsTerminal(base: string): boolean {
  return (
    base === 'bool' ||
    base === 'String' ||
    base === 'Vec<u8>' ||
    base === 'Vec<String>' ||
    /^[ui](8|16|32|64)$/.test(base)
  );
}

/** Strip one `Option` and one `Vec` wrapper. */
function unwrapBase(type: string): string {
  const option = /^Option<(.+)>$/.exec(type);
  let inner = option !== null ? option[1]! : type;
  const vec = /^Vec<(.+)>$/.exec(inner);
  if (vec !== null) {
    inner = vec[1]!;
  }
  return inner;
}

/** Short name of a path-carrying type text. */
function shortName(type: string): string {
  const at = type.lastIndexOf('::');
  return at === -1 ? type : type.slice(at + 2);
}

/**
 * The INDEPENDENT slice selection (the oracle the generated nested tables are
 * held against): the C3 fixed point over verdict-indexed types — plain unit
 * enums, transparent newtypes over a terminal, DERIVED plain structs (impl
 * `derived`, no `deserialize_with`, no `with` beyond `serde_bytes` on
 * `Vec<u8>`) whose unwrapped member bases are terminal or in the slice —
 * seeded with `SecretString`
 * (hand-written transparent pass-through over a plain string, pinned by
 * `crates/foundation/shamir-types/src/entries/secret.rs`). Hand-written
 * `indexed` types (`ByteBuf`, `DurabilityOverride`) are NOT derived plain
 * structs and stay out.
 */
function sliceSelection(): ReadonlySet<string> {
  const slice = new Set<string>(['SecretString']);
  let changed = true;
  while (changed) {
    changed = false;
    for (const name of Object.keys(snapshot.types)) {
      const entry = snapshot.types[name]!;
      if (slice.has(name) || entry.verdict !== 'indexed') continue;
      if (entry.kind === 'enum') {
        const variants = entry.variants ?? [];
        if (variants.length > 0 && variants.every((variant) => variant.shape === 'unit')) {
          slice.add(name);
          changed = true;
        }
      } else if (entry.kind === 'newtype') {
        const fields = entry.fields ?? [];
        // Only TRANSPARENT newtypes over a terminal are eligible (the
        // top-level `serde` facts must carry the `transparent` attribute).
        if (!(entry.serde ?? []).some((fact) => fact.name === 'transparent')) continue;
        if (fields.length === 1 && baseIsTerminal(fields[0]!.type)) {
          slice.add(name);
          changed = true;
        }
      } else if (entry.kind === 'struct') {
        // DERIVED plain structs only: a missing `impl` is not proof of
        // `#[derive(Serialize, Deserialize)]`, so require it.
        if (entry.impl !== 'derived') continue;
        const fields = entry.fields ?? [];
        if (fields.length === 0) continue;
        const pinnedBytes = fields.every((field) => {
          const facts = field.serde ?? [];
          return (
            facts.every(
              (fact) =>
                fact.name !== 'deserialize_with' &&
                (fact.name !== 'with' || (fact.value === 'serde_bytes' && field.type === 'Vec<u8>')),
            ) &&
            // `Vec<u8>` is terminal `bytes` ONLY under `with: serde_bytes`.
            (field.type !== 'Vec<u8>' || facts.some((fact) => fact.name === 'with' && fact.value === 'serde_bytes'))
          );
        });
        const allIn =
          pinnedBytes &&
          fields.every((field) => {
            const base = shortName(unwrapBase(field.type));
            return baseIsTerminal(base) || slice.has(base);
          });
        if (allIn) {
          slice.add(name);
          changed = true;
        }
      }
    }
  }
  return slice;
}

const SLICE = sliceSelection();

/** The INDEPENDENT root payload selection (the C3 variant rule). */
function selectedPayloadVariants(root: string): readonly string[] {
  const selected: string[] = [];
  for (const variant of snapshotVariants(root)) {
    if (variant.shape === 'unit' || !variant.fields || variant.fields.length === 0) {
      continue;
    }
    if (variant.shape === 'newtype') {
      const base = shortName(variant.fields[0]!.type);
      const entry = snapshot.types[base];
      if (SLICE.has(base) && entry !== undefined && entry.kind === 'struct') {
        selected.push(variant.wire);
      }
      continue;
    }
    const allIn = variant.fields.every((field) => {
      const base = shortName(unwrapBase(field.type));
      return baseIsTerminal(base) || SLICE.has(base);
    });
    if (allIn) {
      selected.push(variant.wire);
    }
  }
  return selected;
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

function expectGenerated(generated: string, committed: string, regenerate: string, committedName: string): void {
  if (generated !== committed) {
    const at = firstDifference(generated, committed);
    throw new Error(
      `${committedName} has drifted from the wire dictionary snapshot (first difference at character ${at}); ` +
        `regenerate the committed file with ${regenerate}; ` +
        `generated length ${generated.length}, committed length ${committed.length}`,
    );
  }
  expect(generated).toBe(committed);
}

describe('wire dictionary id tables drift', () => {
  it('regenerating from the snapshot reproduces the committed ids.gen.ts exactly', () => {
    expectGenerated(generateIdTables(snapshot), committedIds, 'generateIdTables(snapshot) from generate-ids.ts', 'ids.gen.ts');
  });

  it('regenerating from the snapshot reproduces the committed nested.gen.ts exactly', () => {
    expectGenerated(
      generateNestedTables(snapshot),
      committedNested,
      'generateNestedTables(snapshot) from generate-nested.ts',
      'nested.gen.ts',
    );
  });

  it('the generated output of a mutated snapshot copy differs from the committed file', () => {
    // A genuine deep copy: nested variant objects must not stay shared with
    // `snapshot`, so the mutation below cannot touch the parsed original.
    const mutated: Snapshot = JSON.parse(JSON.stringify(snapshot)) as Snapshot;
    const requestVariants = mutated.types['DbRequest']!.variants ?? [];
    mutated.types['DbRequest'] = { ...mutated.types['DbRequest']!, variants: requestVariants.slice(1) };
    expect(mutated.types['DbRequest']!.variants!.length).toBe(DB_REQUEST_COUNT - 1);
    expect(generateIdTables(mutated)).not.toBe(committedIds);
  });

  it('a mutated snapshot copy with a removed terminal variant also drifts', () => {
    const mutated: Snapshot = JSON.parse(JSON.stringify(snapshot)) as Snapshot;
    const responseVariants = mutated.types['DbResponse']!.variants ?? [];
    mutated.types['DbResponse'] = { ...mutated.types['DbResponse']!, variants: responseVariants.filter((v) => v.wire !== 'error') };
    expect(generateIdTables(mutated)).not.toBe(committedIds);
  });

  it('a mutated terminal field type also drifts', () => {
    const mutated: Snapshot = JSON.parse(JSON.stringify(snapshot)) as Snapshot;
    const variant = (mutated.types['DbRequest']!.variants ?? []).find((v) => v.wire === 'tx_rollback')!;
    (variant.fields![1] as { type: string }).type = 'u32';
    expect(generateIdTables(mutated)).not.toBe(committedIds);
  });

  it('serde facts on fields of an excluded MIXED variant do not trigger or change the output', () => {
    // Control: `tx_commit` is a mixed variant (non-terminal `error` field),
    // so it is excluded from the payload table before any serde validation.
    // Adding the facts the generator fail-closes on to its TERMINAL field
    // must neither throw nor alter the generated text.
    const mutated: Snapshot = JSON.parse(JSON.stringify(snapshot)) as Snapshot;
    const variant = (mutated.types['DbRequest']!.variants ?? []).find((v) => v.wire === 'tx_commit')!;
    expect(variant.shape).toBe('struct');
    expect(
      variant.fields!.some((field) => {
        const base = shortName(unwrapBase(field.type));
        return !(baseIsTerminal(base) || SLICE.has(base));
      }),
    ).toBe(true);
    const terminalField = variant.fields!.find((field) => {
      const base = shortName(unwrapBase(field.type));
      return baseIsTerminal(base) || SLICE.has(base);
    })!;
    (terminalField as unknown as { serde: { name: string; value?: string }[] }).serde = [
      { name: 'default' },
      { name: 'skip_serializing_if', value: 'Option::is_none' },
      { name: 'deserialize_with', value: 'de_some' },
    ];
    expect(generateIdTables(mutated)).toBe(committedIds);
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

  for (const { root, payload } of ROOTS) {
    const variants = snapshotVariants(root);

    it(`the ${root} payload table covers exactly the C3 slice selection, in declaration order`, () => {
      expect(Object.keys(payload)).toEqual(selectedPayloadVariants(root));
    });

    it(`every ${root} payload table row has index 0..n-1, the snapshot wire name and the Option flag`, () => {
      for (const [wire, rows] of Object.entries(payload)) {
        const variant = variants.find((candidate) => candidate.wire === wire)!;
        expect(variant).toBeDefined();
        // A newtype-over-slice-struct variant emits the INNER struct's member
        // table (its declaration indices and wire names).
        const fields =
          variant.shape === 'newtype'
            ? snapshot.types[shortName(variant.fields![0]!.type)]!.fields ?? []
            : variant.fields ?? [];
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

describe('nested slice tables drift', () => {
  it('SLICE_ENUMS holds exactly the plain unit enums of the slice, with wire names in declaration order', () => {
    const expected: Record<string, readonly string[]> = {};
    for (const name of Object.keys(snapshot.types)) {
      const entry = snapshot.types[name]!;
      if (!SLICE.has(name) || entry.kind !== 'enum') continue;
      expected[name] = (entry.variants ?? []).map((variant) => variant.wire);
    }
    expect({ ...SLICE_ENUMS }).toEqual(expected);
  });

  it('SLICE_NEWTYPES holds exactly the transparent newtypes of the slice, over their inner terminal tag', () => {
    const expected: Record<string, string> = {};
    for (const name of Object.keys(snapshot.types)) {
      const entry = snapshot.types[name]!;
      if (!SLICE.has(name) || entry.kind !== 'newtype') continue;
      const inner = entry.fields![0]!.type;
      // The generated tag is the normalized terminal tag of the inner type.
      const tag =
        inner === 'bool' ? 'bool' : inner === 'String' ? 'string' : inner === 'Vec<String>' ? 'string-array' : inner;
      expect(baseIsTerminal(inner), `${name} inner`).toBe(true);
      // The top-level snapshot facts must pin the `transparent` attribute
      // (except the seeded hand-written `SecretString`).
      if (name !== 'SecretString') {
        expect(entry.impl, name).toBe('derived');
        expect(
          (entry.serde ?? []).some((fact) => fact.name === 'transparent'),
          `${name} transparent`,
        ).toBe(true);
      }
      expected[name] = tag;
    }
    expect({ ...SLICE_NEWTYPES }).toEqual(expected);
  });

  it('SLICE_STRUCTS holds exactly the derived plain structs of the slice', () => {
    const expected: string[] = [];
    for (const name of Object.keys(snapshot.types)) {
      const entry = snapshot.types[name]!;
      if (!SLICE.has(name) || entry.kind !== 'struct') continue;
      expected.push(name);
    }
    expect(Object.keys(SLICE_STRUCTS)).toEqual(expected);
  });

  it('every slice struct row has index 0..n-1, the snapshot wire name, the Option flag and the serde facts', () => {
    for (const [name, table] of Object.entries(SLICE_STRUCTS)) {
      const fields = snapshot.types[name]!.fields!;
      expect(table.fields.length, name).toBe(fields.length);
      const deny = (snapshot.types[name]!.serde ?? []).some((fact) => fact.name === 'deny_unknown_fields');
      expect(table.deny, `${name}.deny`).toBe(deny);
      table.fields.forEach((row, index) => {
        const field = fields[index]!;
        const payloadRow = row as unknown as PayloadFieldRow;
        expect(payloadRow.index, `${name}[${index}]`).toBe(index);
        expect(payloadRow.wire, `${name}[${index}]`).toBe(field.wire);
        expect(/^Option<.+>$/.test(field.type), `${name}[${index}].option`).toBe(payloadRow.option);
        const expectedSerde = (field.serde ?? []).map((fact) =>
          fact.value === undefined ? [fact.name] : [fact.name, fact.value],
        );
        expect(payloadRow.serde, `${name}[${index}].serde`).toEqual(expectedSerde);
        const optionStripped = /^Option<(.+)>$/.test(field.type) ? field.type.replace(/^Option<(.+)>$/, '$1') : field.type;
        const vecElem = /^Vec<(.+)>$/.exec(optionStripped);
        expect(payloadRow.vec === true, `${name}[${index}].vec`).toBe(
          vecElem !== null && SLICE.has(shortName(vecElem[1]!)),
        );
        if ((field.serde ?? []).some((fact) => fact.name === 'default')) {
          expect(payloadRow.dv !== undefined, `${name}[${index}].dv`).toBe(true);
        } else {
          expect(payloadRow.dv, `${name}[${index}].dv`).toBeUndefined();
        }
      });
    }
  });

  it('the slice is exactly the rule closure: 115 types with the pinned shape and impl constraints', () => {
    expect(SLICE.size).toBe(115);
    let enums = 0;
    let newtypes = 0;
    let structs = 0;
    for (const name of SLICE) {
      const entry = snapshot.types[name]!;
      if (name === 'SecretString') {
        // The only seeded exception: hand_written transparent newtype over a
        // plain string (crates/foundation/shamir-types/src/entries/secret.rs).
        expect(entry.kind, name).toBe('newtype');
        expect(entry.verdict, name).toBe('named');
        expect(entry.impl, name).toBe('hand_written');
        newtypes += 1;
        continue;
      }
      expect(entry.verdict, name).toBe('indexed');
      expect(entry.impl, name).toBe('derived');
      if (entry.kind === 'enum') {
        const variants = entry.variants ?? [];
        expect(variants.length > 0, name).toBe(true);
        expect(variants.every((variant) => variant.shape === 'unit'), name).toBe(true);
        enums += 1;
      } else if (entry.kind === 'newtype') {
        expect((entry.fields ?? []).length, name).toBe(1);
        expect(baseIsTerminal(entry.fields![0]!.type), name).toBe(true);
        newtypes += 1;
      } else if (entry.kind === 'struct') {
        expect((entry.fields ?? []).length > 0, name).toBe(true);
        structs += 1;
      } else {
        throw new Error(`unexpected slice kind ${String(entry.kind)} on ${name}`);
      }
    }
    expect(enums).toBe(33);
    expect(newtypes).toBe(3);
    expect(structs).toBe(79);
    expect(SLICE.has('ByteBuf')).toBe(false);
    expect(SLICE.has('DurabilityOverride')).toBe(false);
  });

  it('a mutated slice struct member type drifts the nested tables', () => {
    const mutated: Snapshot = JSON.parse(JSON.stringify(snapshot)) as Snapshot;
    const struct = mutated.types['ShapeStatsRow']!;
    (struct.fields![0] as { type: string }).type = 'u32';
    expect(generateNestedTables(mutated)).not.toBe(committedNested);
  });

  it('a mutated unit enum variant list drifts the nested tables', () => {
    const mutated: Snapshot = JSON.parse(JSON.stringify(snapshot)) as Snapshot;
    mutated.types['CancelOutcome'] = {
      ...mutated.types['CancelOutcome']!,
      variants: mutated.types['CancelOutcome']!.variants!.slice(1),
    };
    expect(generateNestedTables(mutated)).not.toBe(committedNested);
  });

  it('a snapshot copy whose bytes member loses serde_bytes drifts the nested tables', () => {
    // `Vec<u8>` is terminal `bytes` ONLY under `with: serde_bytes`: removing
    // the attribute from a selected member must exclude the struct (fixed
    // point) and change the generated text.
    const mutated: Snapshot = JSON.parse(JSON.stringify(snapshot)) as Snapshot;
    const struct = mutated.types['ChangePasswordSecrets']!;
    expect(struct.impl).toBe('derived');
    const field = struct.fields!.find((candidate) => candidate.wire === 'client_proof_old')!;
    expect(field.type).toBe('Vec<u8>');
    (field as unknown as { serde: { name: string; value?: string }[] }).serde = (field.serde ?? []).filter(
      (fact) => !(fact.name === 'with' && fact.value === 'serde_bytes'),
    );
    const generated = generateNestedTables(mutated) as unknown as string;
    expect(generated).not.toBe(committedNested);
    expect(generated.includes("'ChangePasswordSecrets'")).toBe(false);
  });

  it('a snapshot copy with a demoted verdict shrinks the slice tables', () => {
    const mutated: Snapshot = JSON.parse(JSON.stringify(snapshot)) as Snapshot;
    mutated.types['ApiTokenMode'] = { ...mutated.types['ApiTokenMode']!, verdict: 'named' };
    const generated = generateNestedTables(mutated) as unknown as string;
    expect(generated).not.toBe(committedNested);
    // The demoted type is gone from the enum table, and the struct that uses
    // it as a member type is excluded by the fixed point as well.
    expect(generated.includes("'ApiTokenMode'")).toBe(false);
    expect(generated.includes("'ApiTokenView'")).toBe(false);
  });
});
