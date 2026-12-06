/**
 * Round C4k (task #2030, prompt 277) mirror drift fixture, split OUT of
 * `ids-drift.test.ts` to keep that file within its 1000-line budget. The
 * mirrors here are independent of `../../c4k-seeds.ts` — a mirror that
 * disagrees with the seed file is how a previous round broke CI.
 */

import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

import { SLICE_ADAPTERS } from '../generated/nested.gen.js';
import {
  ADAPTER_MODULE_NAMES,
  ADAPTER_ORACLE_SEEDS,
  SLICE,
  snapshot,
} from './adapter-mirror.js';

const committedNestedUrl = new URL('../generated/nested.gen.ts', import.meta.url);
const committedNested = readFileSync(committedNestedUrl, 'utf8');

/** The C4k adapter seed (mirror of `C4K_ADAPTER_ORACLE_SEEDS` in
 * `../../c4k-seeds.ts`): exact numeric goldens `SIMPLE_NUMERIC`/
 * `KEYSET_MIN_NUMERIC`/`MINIMAL_NUMERIC`/`FULL_NUMERIC`
 * (`converted/ddl_side/field_rule_tests.rs` lines 94-199, asserted 290-446
 * against the REAL `wire_encode`; `MINIMAL_NUMERIC` lines 117-121 is
 * decoder coverage only). `QueryRecord` stays OUT (no converted exact-byte
 * oracle: response_tests.rs variant 27 asserts against `wire_encode` and
 * prefix/roundtrip only). */
const C4K_ADAPTER_SEEDS: ReadonlySet<string> = new Set(['FieldRuleDto']);

/** The C4k BLOCKED type (mirror of `C4K_BLOCKED_TYPES` in `../../c4k-seeds.ts`):
 * `Select` closes over the C4j2 addition `SelectItem` and its exact bytes
 * are the `Select::all()` sub-frame of the ReadQuery golden
 * (`read_query_tests.rs` NUMERIC bytes 10-15 `82 00 91 00 01 c2`, asserted
 * 56 against the REAL encoder) — but seeding it would push the slice graph
 * longest path / `SLICE_DEPTH_BUDGET` to 5, which needs an owner budget
 * decision. */
const C4K_BLOCKED_TYPES: ReadonlySet<string> = new Set(['Select']);

describe('round C4k mirror drift', () => {
  it('the FieldRuleDto adapter seed is present, hand_written and adapter-owned', () => {
    for (const name of C4K_ADAPTER_SEEDS) {
      const entry = snapshot.types[name]!;
      expect(entry.impl, name).toBe('hand_written'); // the adapter-owned seed (`named` verdict)
      // `FieldRuleDto` is hand_written: it is generated in the separate
      // `SLICE_ADAPTERS` table, NOT selected by the derived-type fixed-point
      // `SLICE` (which only selects derived enums/newtypes/structs).
      expect(SLICE.has(name), name).toBe(false);
      expect((SLICE_ADAPTERS as Readonly<Record<string, unknown>>)[name], name).toEqual({
        adapter: 'field-rule-dto',
        members: 4,
      });
      expect(Object.keys(SLICE_ADAPTERS), name).toContain(name);
      expect(ADAPTER_ORACLE_SEEDS.has(name), name).toBe(true);
      expect(ADAPTER_MODULE_NAMES[name], name).toBe('field-rule-dto'); // the `impl/c4k/` module
      expect(committedNested.includes(`'${name}'`), name).toBe(true); // in the committed tables
    }
    expect(snapshot.types['QueryRecord']).toBeDefined();
    expect(SLICE.has('QueryRecord'), 'QueryRecord').toBe(false); // stays OUT
    expect(Object.hasOwn(SLICE_ADAPTERS, 'QueryRecord'), 'QueryRecord').toBe(false);
  });

  it('Select stays OUT of every generated table (blocked: SLICE_DEPTH_BUDGET owner decision)', () => {
    for (const name of C4K_BLOCKED_TYPES) {
      expect(SLICE.has(name), name).toBe(false);
      expect(ADAPTER_ORACLE_SEEDS.has(name), name).toBe(false);
      expect(committedNested.includes(`'${name}'`), name).toBe(false);
    }
  });
});
