/**
 * Round C4k (task #2030, prompt 277) mirror drift fixture, split OUT of
 * `ids-drift.test.ts` to keep that file within its 1000-line budget. The
 * mirrors here are independent of `../../c4k-seeds.ts` — a mirror that
 * disagrees with the seed file is how a previous round broke CI.
 */

import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

import { C4K_BLOCKED_TYPES } from '../../../c4k-seeds.js';

import { SLICE_ADAPTERS } from '../generated/nested.gen.js';
import { DB_REQUEST_PAYLOAD_FIELDS, DB_RESPONSE_PAYLOAD_FIELDS } from '../generated/ids.gen.js';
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
 * decoder coverage only). The `record` ROOT is ADMITTED by the C4k
 * remainder: `cursor_roots_tests.rs` pins its exact numeric bytes
 * (`RECORD_NUMERIC` = `81 1b 81 00 07`). `QueryRecord` is adapter-owned too (exact
 * literals `converted/read_side/core/query_record_tests.rs`). */
const C4K_ADAPTER_SEEDS: Readonly<Record<string, { adapter: string; members: number }>> = {
  FieldRuleDto: { adapter: 'field-rule-dto', members: 4 },
  QueryRecord: { adapter: 'query-record', members: 0 },
};

/** The C4k ADMITTED structs (the former `C4K_BLOCKED_TYPES` entry plus the
 * remainder, mirror of `../../c4k-seeds.ts`): `Select` closes over the C4j2
 * addition `SelectItem` and its exact bytes are the `Select::all()` sub-frame
 * of the ReadQuery golden (`read_query_tests.rs` NUMERIC bytes 10-15
 * `82 00 91 00 01 c2`, asserted 58 against the REAL encoder). The owner
 * budget decision moved the derived `SLICE_DEPTH_BUDGET` 4 -> 5. The C4k
 * remainder admits `ReadQuery`/`QueryResult`/`AddSchemaRuleOp`/
 * `CreateTableOp`/`SetTableSchemaOp` (oracle f1ec38025 pins each full
 * reached shape) and the derived budget moves 5 -> 6: the graph-derived
 * longest path is now ReadQuery -> Select -> SelectItem -> SelectExpr ->
 * SelectExprValue (5 slice-graph levels + 1 root-payload level). */
const C4K_ADMITTED_STRUCTS: ReadonlySet<string> = new Set([
  'Select', 'ReadQuery', 'QueryResult', 'AddSchemaRuleOp', 'CreateTableOp', 'SetTableSchemaOp',
]);

/** The C4k remainder ADMITTED ext enum: `Temporal` (the `Temporal::is_latest`
 * skip predicate's type; pinned by the ReadQuery goldens). */
const C4K_ADMITTED_EXT_ENUMS: ReadonlySet<string> = new Set(['Temporal']);

/** The C4k remainder ADMITTED root payload variants (mirror of
 * `ROOT_ADAPTER_PAYLOAD_SEEDS` in `../../ids/nested-seeds.ts` plus the two
 * unseeded slice-STRUCT closures). */
const C4K_ADMITTED_ROOTS: ReadonlySet<string> = new Set(['create_cursor', 'cursor_page', 'record']);

describe('round C4k mirror drift', () => {
  it('each C4k adapter seed is present, hand_written and adapter-owned', () => {
    for (const [name, expected] of Object.entries(C4K_ADAPTER_SEEDS)) {
      const entry = snapshot.types[name]!;
      expect(entry.impl, name).toBe('hand_written'); // the adapter-owned seed (`named` verdict)
      // The adapter seeds are hand_written: they are generated in the
      // separate `SLICE_ADAPTERS` table, NOT selected by the derived-type
      // fixed-point `SLICE` (which only selects derived enums/newtypes/structs).
      expect(SLICE.has(name), name).toBe(false);
      expect((SLICE_ADAPTERS as Readonly<Record<string, unknown>>)[name], name).toEqual(expected);
      expect(Object.keys(SLICE_ADAPTERS), name).toContain(name);
      expect(ADAPTER_ORACLE_SEEDS.has(name), name).toBe(true);
      expect(ADAPTER_MODULE_NAMES[name], name).toBe(expected.adapter); // the `impl/c4k/` module
      expect(committedNested.includes(`'${name}'`), name).toBe(true); // in the committed tables
    }
    expect(snapshot.types['QueryRecord']).toBeDefined();
    // QueryRecord is adapter-owned (derived-type SLICE never selects it):
    expect(SLICE.has('QueryRecord'), 'QueryRecord').toBe(false);
    expect(Object.hasOwn(SLICE_ADAPTERS, 'QueryRecord'), 'QueryRecord').toBe(true);
    expect((SLICE_ADAPTERS as Readonly<Record<string, unknown>>)['QueryRecord']).toEqual({
      adapter: 'query-record',
      members: 0,
    });
    expect(committedNested.includes("'QueryRecord'"), 'QueryRecord adapter row').toBe(true);
  });

  it('the C4k structs and Temporal are IN the slice and the committed tables', () => {
    for (const name of C4K_ADMITTED_STRUCTS) {
      expect(SLICE.has(name), name).toBe(true);
      expect(ADAPTER_ORACLE_SEEDS.has(name), name).toBe(false); // a struct seed, not an adapter seed
      expect(committedNested.includes(`'${name}'`), name).toBe(true);
    }
    // Select's exact member rows (the first executor's pins, unchanged).
    expect(committedNested.includes("wire: 'items', type: 'SelectItem'"), 'Select items row').toBe(true);
    expect(committedNested.includes("wire: 'distinct', type: 'bool', option: false, dv: false"), 'Select distinct row').toBe(true);
    // ReadQuery's pinned skip predicates and defaults.
    expect(committedNested.includes("wire: 'pagination', type: 'Pagination', option: false, dv: 'None'"), 'ReadQuery pagination row').toBe(true);
    expect(committedNested.includes("skip_serializing_if', 'Temporal::is_latest'"), 'ReadQuery temporal skip').toBe(true);
    expect(committedNested.includes("dv: { items: ['all'], distinct: false }"), 'default_select literal').toBe(true);
    // QueryResult's pinned facts.
    expect(committedNested.includes("skip_serializing_if', 'std::ops::Not::not'"), 'QueryResult skipped skip').toBe(true);
    expect(committedNested.includes("type: 'u64', option: true, vec: true, dv: null"), 'QueryResult versions row').toBe(true);
    expect(committedNested.includes("['with', 'crate::wire::record_id_string::option']"), 'QueryResult op_id base58').toBe(true);
    for (const name of C4K_ADMITTED_EXT_ENUMS) {
      expect(SLICE.has(name), name).toBe(true);
      expect(committedNested.includes(`'${name}': Object.freeze({\n    deny: true,`), `${name} ext table`).toBe(true);
    }
    expect(C4K_BLOCKED_TYPES.size, 'no blocked type remains').toBe(0);
  });

  it('the three cursor roots are IN the committed payload tables (f1ec38025 pins every exact literal)', () => {
    const committedIds = readFileSync(new URL('../generated/ids.gen.ts', import.meta.url), 'utf8');
    type PayloadRow = { readonly type: string };
    const requestFields = DB_REQUEST_PAYLOAD_FIELDS as unknown as Readonly<Record<string, readonly PayloadRow[]>>;
    const responseFields = DB_RESPONSE_PAYLOAD_FIELDS as unknown as Readonly<Record<string, readonly PayloadRow[]>>;
    for (const wire of C4K_ADMITTED_ROOTS) {
      const table = requestFields[wire] ?? responseFields[wire];
      expect(table, wire).toBeDefined();
      expect(committedIds.includes(`'${wire}': Object.freeze([`), wire).toBe(true);
    }
    // create_cursor closes over ReadQuery; cursor_page over QueryResult/CursorId.
    expect(requestFields['create_cursor']!.map((field) => field.type)).toEqual(['u32', 'string', 'ReadQuery', 'u32']);
    expect(responseFields['cursor_page']!.map((field) => field.type)).toEqual(['CursorId', 'QueryResult', 'bool']);
    expect(responseFields['record']!.map((field) => field.type)).toEqual(['QueryRecord']);
  });
});
