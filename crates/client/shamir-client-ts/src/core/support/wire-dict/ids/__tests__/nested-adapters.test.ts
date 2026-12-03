/** Round C4c-2 drift controls for `SLICE_ADAPTERS` (item 1): the adapter set is EXACTLY the closed seed list, every row is snapshot-derived (fail-closed), a mutated snapshot fails byte comparison, and an independent fixed-point mirror reproduces the committed slice tables. The mirror and the snapshot load live in `./adapter-mirror.js`. */

import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

import { generateNestedTables, memberTag } from '../generate-nested.js';
import { DB_REQUEST_PAYLOAD_ENUMS } from '../generated/ids.gen.js';
import {
  SLICE_ADAPTERS,
  SLICE_ENUMS,
  SLICE_EXT_ENUMS,
  SLICE_NEWTYPES,
  SLICE_STRUCTS,
} from '../generated/nested.gen.js';
import {
  ADAPTER_MODULE_NAMES,
  ADAPTER_ORACLE_SEEDS,
  ROOT_ENUM_PAYLOAD_SEEDS_MIRROR,
  SLICE,
  memberAdmissible,
  payloadEnumInnerAdmissible,
  sliceSelection,
  snapshot,
  structMemberAdmissible,
} from './adapter-mirror.js';
import type { Snapshot } from './adapter-mirror.js';

const committedNestedUrl = new URL('../generated/nested.gen.ts', import.meta.url);
const committedNested = readFileSync(committedNestedUrl, 'utf8');

/** One emitted member row, narrowed to the facts these controls read. */
interface MemberRow {
  readonly type: string;
}

describe('adapter-owned family drift (round C4c-2)', () => {
  it('SLICE_ADAPTERS is exactly the closed seed list, in snapshot key order', () => {
    const expected = Object.keys(snapshot.types).filter((name) => ADAPTER_ORACLE_SEEDS.has(name));
    expect(Object.keys(SLICE_ADAPTERS)).toEqual(expected);
    expect(Object.keys(SLICE_ADAPTERS)).toEqual([
      // Round C4d: the three admin request adapters join FIRST (snapshot
      // key order: indices 19/25/26 against 38/42/52/222).
      'ListActivityReq',
      'ListShapeStatsReq',
      'ResetShapeStatsReq',
      'DurabilityOverride',
      'TableRef',
      'TransactionInfo',
      'Filter',
      'FilterValue',
      'RecordId',
    ]);
    expect(expected.length).toBe(ADAPTER_ORACLE_SEEDS.size);
    // Round C4c-2 continuation: the `record_id_wire` fixed 16-byte bin form
    // (db_message.rs lines 375-420) IS pinned — the exact literals are
    // hand-derived from the Rust sources and validated in CI — so RecordId
    // is adapter-owned with its single member.
    expect(SLICE_ADAPTERS['RecordId']).toEqual({ adapter: 'record-id', members: 1 });
  });

  it('DurabilityOverride is adapter-owned: its converted oracle pins exact golden literals', () => {
    // Re-evaluated: repo_ops_tests.rs (under converted/ddl_side/
    // repo_repl_source_tests/) carries exact byte-array literals
    // CREATE_DURABILITY_FULL (lines 59-67), ALTER_WITH_DEFAULT_DURABILITY
    // (line 70) and ALTER_DURABILITY_U64_MAX (lines 75-81), each enforced
    // by an exact `assert_eq!(wire_encode(...), CONSTANT)` check (lines
    // 141-144, 153-178). Its header (lines 19-21) says no PRIOR converted
    // oracle pinned these bytes and that they are hand-derived — it does
    // NOT say this converted oracle lacks literal pins, so the seed rule
    // admits the type.
    expect(Object.hasOwn(SLICE_ADAPTERS, 'DurabilityOverride')).toBe(true);
    expect(Object.hasOwn(snapshot.types, 'DurabilityOverride')).toBe(true);
    expect(snapshot.types['DurabilityOverride']!.impl).toBe('hand_written');
    expect(SLICE_ADAPTERS['DurabilityOverride']).toEqual({ adapter: 'durability-override', members: 4 });
    // The other enclosing structs stay OUT behind the parent seed gate:
    // an adapter owns the MEMBER type, not `CreateRepoOp` (id 5) or
    // `AlterRepoOp` (id 1), and neither has its own seed entry. Round C4f
    // item 4 seeds `StatusRepository` (the response-side status helper) so
    // it LEFT this negative list — it now carries the first
    // `ADAPTER_MEMBER_STRUCT_SEEDS` entry (see `../nested-seeds.ts`).
    for (const rider of ['AlterRepoOp', 'CreateRepoOp']) {
      expect(Object.hasOwn(SLICE_STRUCTS, rider), rider).toBe(false);
      expect(ADAPTER_ORACLE_SEEDS.has(rider), rider).toBe(false);
      expect(sliceSelection(snapshot).has(rider), rider).toBe(false);
    }
  });

  it('every row carries the derived adapter module name and the snapshot member count', () => {
    for (const [name, row] of Object.entries(SLICE_ADAPTERS)) {
      const entry = snapshot.types[name]!;
      expect(entry.impl, `${name}.impl`).toBe('hand_written');
      const expectedAdapter = Object.hasOwn(ADAPTER_MODULE_NAMES, name)
        ? ADAPTER_MODULE_NAMES[name]
        : undefined;
      expect(expectedAdapter, `${name}.adapter mirror`).toBeDefined();
      expect(row.adapter, `${name}.adapter`).toBe(expectedAdapter);
      expect(row.members, `${name}.members`).toBe((entry.fields ?? []).length);
    }
  });

  it('only the SEEDED adapter-membership parent names an adapter-owned type in a member row', () => {
    // Round C4c-2 ratchet, widened by round C4f item 4: a struct/variant
    // member row may name an adapter-owned type ONLY when its enclosing
    // struct carries an `ADAPTER_MEMBER_STRUCT_SEEDS` entry (`StatusRepository`
    // — members `effective`/`stored` resolve through the runtime registry,
    // exactly the resolution `root/nested.ts` `readSliceValue` already owns).
    // Every UNSEEDED naming stays forbidden.
    const seeded = ['StatusRepository'];
    for (const [name, table] of Object.entries(SLICE_STRUCTS)) {
      for (const field of table.fields) {
        const row = field as unknown as MemberRow;
        if (ADAPTER_ORACLE_SEEDS.has(row.type)) {
          expect(seeded, `${name}.${row.type}`).toContain(name);
        }
      }
    }
    for (const [name, table] of Object.entries(SLICE_EXT_ENUMS)) {
      for (const variant of table.variants) {
        for (const field of variant.fields) {
          const row = field as unknown as MemberRow;
          expect(ADAPTER_ORACLE_SEEDS.has(row.type), `${name}.${row.type}`).toBe(false);
        }
      }
    }
  });

  it('the independent fixed point with adapter membership reproduces every committed slice table', () => {
    const enums: string[] = [];
    const extEnums: string[] = [];
    const newtypes: string[] = [];
    const structs: string[] = [];
    for (const name of Object.keys(snapshot.types)) {
      if (!SLICE.has(name)) continue;
      const entry = snapshot.types[name]!;
      if (ADAPTER_ORACLE_SEEDS.has(name)) {
        fail(`${name} must never be selected into the slice tables`);
      }
      if (entry.kind === 'enum') {
        const variants = entry.variants ?? [];
        const allUnit = variants.length > 0 && variants.every((variant) => variant.shape === 'unit');
        (allUnit ? enums : extEnums).push(name);
      } else if (entry.kind === 'newtype') {
        newtypes.push(name);
      } else if (entry.kind === 'struct') {
        structs.push(name);
      }
    }
    expect(Object.keys(SLICE_ENUMS)).toEqual(enums);
    expect(Object.keys(SLICE_EXT_ENUMS)).toEqual(extEnums);
    expect(Object.keys(SLICE_NEWTYPES)).toEqual(newtypes);
    expect(Object.keys(SLICE_STRUCTS)).toEqual(structs);
    // Repo ops stay out behind the empty struct seed gate. Round C4f
    // (task #2115) admits the base58-`RecordId` riders `SchemaMigrationTarget`,
    // `CorruptRecordRef` and `DdlOpStatus` through the closed
    // `BASE58_MEMBER_STRUCT_SEEDS` gate (their members resolve through the
    // `record-id-base58` member tag, not the adapter registry) and item 4
    // admits `StatusRepository` through the seeded
    // `ADAPTER_MEMBER_STRUCT_SEEDS` gate; they left this negative list.
    for (const rider of ['AlterRepoOp', 'CreateRepoOp']) {
      expect(structs.includes(rider), rider).toBe(false);
    }
  });

  it('admits an adapter member only if its enclosing struct is seeded', () => {
    // Positive gate control: seeding the parent admits it (`AlterRepoOp`'s
    // only member, `durability: Option<DurabilityOverride>`, is membership-
    // admissible now that `DurabilityOverride` is adapter-owned). Negative:
    // the parent itself is unseeded in the COMMITTED seed list (round C4f
    // item 4 seeds only `StatusRepository`), so the
    // `ADAPTER_MEMBER_STRUCT_SEEDS` gate keeps it OUT (SLICE check below
    // and the rider list in the fixed-point test above).
    expect(sliceSelection(snapshot, new Set(['AlterRepoOp'])).has('AlterRepoOp')).toBe(true);
    expect(memberAdmissible({ type: 'TableRef', serde: [] as const }, SLICE)).toBe(true);
    const candidate: Snapshot = JSON.parse(JSON.stringify(snapshot)) as Snapshot;
    candidate.types['SyntheticTableRefHolder'] = {
      kind: 'struct', verdict: 'indexed', impl: 'derived',
      fields: [{ wire: 't', type: 'TableRef', serde: [] as const }],
    };
    expect(sliceSelection(candidate).has('SyntheticTableRefHolder')).toBe(false);
    expect(sliceSelection(candidate, new Set(['SyntheticTableRefHolder'])).has('SyntheticTableRefHolder')).toBe(true);
    expect(SLICE.has('AlterRepoOp')).toBe(false);
    expect(generateNestedTables(snapshot)).toBe(committedNested);
  });

  it('an unseeded adapter candidate never becomes adapter-owned', () => {
    // Fail-closed: demoting a SEEDED hand_written type aborts generation.
    // Round C4c-2 continuation: RecordId IS seeded, so demoting it to
    // `impl: derived` now FAILS the hand_written gate instead of silently
    // dropping the row.
    const demoted: Snapshot = JSON.parse(JSON.stringify(snapshot)) as Snapshot;
    demoted.types['RecordId'] = { ...demoted.types['RecordId']!, impl: 'derived' };
    expect(() => generateNestedTables(demoted)).toThrowError(/RecordId/);
    // The same fail-closed control for another type INSIDE the seed list: demoting
    // `DurabilityOverride` to `impl: derived` must abort the generation.
    const demotedDurability: Snapshot = JSON.parse(JSON.stringify(snapshot)) as Snapshot;
    demotedDurability.types['DurabilityOverride'] = { ...demotedDurability.types['DurabilityOverride']!, impl: 'derived' };
    expect(() => generateNestedTables(demotedDurability)).toThrowError(/DurabilityOverride/);
    // An UNSEEDED hand_written candidate still never joins the family.
    expect(Object.hasOwn(SLICE_ADAPTERS, 'ByteBuf')).toBe(false);
  });

  it('memberTag admits a Vec of an adapter-owned type (transparent wrapper)', () => {
    // Round C4c-2: wrappers are transparent; a `Vec<TableRef>` member resolves through the registry like a plain member. Both classifiers, bare and wrapped.
    const field = (type: string) => ({ wire: 'm', type, serde: [] as const });
    expect(memberTag(field('Vec<TableRef>'), SLICE)).toEqual({ option: false, vec: true, tag: 'TableRef' });
    expect(memberTag(field('Option<Vec<TransactionInfo>>'), SLICE)).toEqual({ option: true, vec: true, tag: 'TransactionInfo' });
    expect(memberTag(field('TableRef'), SLICE)).toEqual({ option: false, vec: false, tag: 'TableRef' });
    for (const type of ['TableRef', 'Vec<TableRef>', 'Option<Vec<TransactionInfo>>']) {
      expect(memberAdmissible(field(type), SLICE), type).toBe(true);
    }
    // Continuation: Vec<RecordId> and the pinned `with: record_id_wire`
    // fact on the RecordId member are admitted (db_message.rs lines 385,
    // 404-420).
    expect(memberAdmissible(field('Vec<RecordId>'), SLICE)).toBe(true);
    expect(memberTag(field('Vec<RecordId>'), SLICE)).toEqual({ option: false, vec: true, tag: 'RecordId' });
    expect(
      memberTag({ wire: 'k', type: 'RecordId', serde: [{ name: 'with', value: 'record_id_wire' }] }, SLICE),
    ).toEqual({ option: false, vec: false, tag: 'RecordId' });
  });

  it('Option<Vec<u8>> is not member-admissible even with serde_bytes (bytes-form negative control)', () => {
    // `memberTag` accepts `bytes` ONLY for the exact `Vec<u8>` type; `Option<Vec<u8>>` fails with or without the annotation, so both mirrors must reject it.
    const sb = [{ name: 'with', value: 'serde_bytes' }] as const;
    expect(() => memberTag({ wire: 'm', type: 'Option<Vec<u8>>', serde: sb }, SLICE)).toThrowError();
    expect(memberAdmissible({ wire: 'm', type: 'Option<Vec<u8>>', serde: sb }, SLICE)).toBe(false);
    expect(structMemberAdmissible({ type: 'Option<Vec<u8>>', serde: sb }, SLICE)).toBe(false);
    expect(structMemberAdmissible({ type: 'Vec<u8>', serde: sb }, SLICE)).toBe(true);
    expect(memberAdmissible({ wire: 'm', type: 'Vec<u8>', serde: sb }, SLICE)).toBe(true);
  });

  it('a mutated adapter-owned snapshot fails the byte comparison', () => {
    const mutated: Snapshot = JSON.parse(JSON.stringify(snapshot)) as Snapshot;
    const entry = mutated.types['TableRef']!;
    mutated.types['TableRef'] = {
      ...entry,
      fields: [...(entry.fields ?? []), { wire: 'extra', type: 'u8', serde: [] }],
    };
    expect((mutated.types['TableRef']!.fields ?? []).length).toBe(3);
    const generated = generateNestedTables(mutated);
    expect(generated).not.toBe(committedNested);
    expect(generated).toContain("'TableRef': Object.freeze({ adapter: 'table-ref', members: 3 })");
  });

  it('the DbRequest:repl seed mirror pins the generated payload-enum table exactly (round C4d)', () => {
    // Independent root-qualified mirror: only `DbRequest:repl` is seeded; the
    // same-named `DbResponse` variant exists in the snapshot but stays OUT
    // (no DbResponse enum table is generated at all).
    const seeded = [...ROOT_ENUM_PAYLOAD_SEEDS_MIRROR];
    expect(seeded).toEqual(['DbRequest:repl']);
    expect({ ...DB_REQUEST_PAYLOAD_ENUMS }).toEqual(
      Object.fromEntries(
        seeded
          .filter((key) => key.startsWith('DbRequest:'))
          .map((key) => [key.slice('DbRequest:'.length), 'ReplRequest']),
      ),
    );
    expect(seeded.some((key) => key.startsWith('DbResponse:'))).toBe(false);
    expect(snapshot.types['DbResponse']!.variants!.some((variant) => variant.wire === 'repl')).toBe(true);
    // Mirror of the external-not-all-unit gate: the seeded inner type is an
    // externally tagged enum with a non-unit variant; the same wire name on
    // the OTHER root is not a valid key (root qualification).
    expect(payloadEnumInnerAdmissible('DbRequest', 'repl', 'ReplRequest', SLICE)).toBe(true);
    expect(payloadEnumInnerAdmissible('DbResponse', 'repl', 'ReplRequest', SLICE)).toBe(false);
  });

  it('the rows are read from the snapshot: a missing or demoted seed fails closed', () => {
    const withoutTransactionInfo: Snapshot = JSON.parse(JSON.stringify(snapshot)) as Snapshot;
    const { TransactionInfo: _removed, ...types } = withoutTransactionInfo.types;
    expect(_removed).toBeDefined();
    expect(() => generateNestedTables({ types })).toThrowError(/TransactionInfo/);
    const demoted: Snapshot = JSON.parse(JSON.stringify(snapshot)) as Snapshot;
    demoted.types['TableRef'] = { ...demoted.types['TableRef']!, impl: 'derived' };
    expect(() => generateNestedTables(demoted)).toThrowError(/TableRef/);
  });
});

function fail(message: string): never {
  throw new Error(message);
}
