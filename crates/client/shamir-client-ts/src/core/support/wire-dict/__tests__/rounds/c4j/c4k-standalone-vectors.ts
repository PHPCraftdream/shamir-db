/**
 * Round C4k (task #2030, prompt 277) standalone accept vectors: the flat
 * 21-field `FieldRuleDto` adapter and the `Select` struct, DATA ONLY. Every
 * hex lives in the shared `numeric_vectors.json`; every `expected` is the
 * exact named form `readSliceValue` produces and the ONLY form
 * `writeSliceValue` re-encodes canonically. Rust goldens:
 * - `field-rule-*`: `converted/ddl_side/field_rule_tests.rs`
 *   (`MINIMAL_NUMERIC` lines 117-121, `SIMPLE_NUMERIC` lines 94-100,
 *   `KEYSET_MIN_NUMERIC` lines 106-112, `FULL_NUMERIC` lines 175-199, each
 *   asserted against the REAL `wire_encode` at lines 290-446);
 * - `select-empty-all`: bytes 10-15 of the ReadQuery golden
 *   (`converted/read_side/filter/read_query_tests.rs` NUMERIC, asserted
 *   line 56 against the REAL encoder).
 * `QueryRecord` is NOT admitted this round: no converted oracle pins its
 * exact numeric bytes with golden literals (`response_tests.rs` variant 27
 * asserts against `wire_encode` and prefix/roundtrip only), so it has no
 * vectors, no adapter and no generated row.
 */

import type { NestedAcceptRow } from '../../../ids/__tests__/standalone-c4-vectors.js';

/** The total 21-member named form of `FieldRuleDto` (absent `None`/`false`
 * members are `null`/`false`). */
function rule(overrides: Readonly<Record<string, unknown>>): Readonly<Record<string, unknown>> {
  return {
    path: null, type: null, keyset_safe: false, required: null, nullable: null,
    unsigned: null, min: null, max: null, len: null, max_len: null, min_len: null,
    one_of: null, default: null, array_of: null, scalar: null, format: null,
    compare: null, foreign_key: null, unique: null, auto_now: false,
    auto_now_add: false, ...overrides,
  };
}

/** The 5 round-C4k standalone frames. */
export const C4K_NESTED_ACCEPT_VECTORS: ReadonlyArray<NestedAcceptRow> = [
  // field-rule-minimal (10 bytes): fixmap(2) {0: ["a"], 1: "int"}. Recount:
  // 1 + (1 + 3) + (1 + 4) = 10. Second recount: 20 hex digits, even.
  { name: 'field-rule-minimal', type: 'FieldRuleDto', expected: rule({ path: ['a'], type: 'int' }) },
  // field-rule-simple (20 bytes): fixmap(4) {0: ["name"], 1: "string",
  // 3: true, 10: 2}. Recount: 1 + 7 + 8 + 2 + 2 = 20. Second recount:
  // 40 hex digits, even.
  { name: 'field-rule-simple', type: 'FieldRuleDto', expected: rule({ path: ['name'], type: 'string', required: true, min_len: 2 }) },
  // field-rule-keyset-min (22 bytes): fixmap(4) {0: ["name"], 1: "string",
  // 2: true, 6: {0: 5}}. Recount: 1 + 7 + 8 + 2 + 4 = 22. Second recount:
  // 44 hex digits, even.
  { name: 'field-rule-keyset-min', type: 'FieldRuleDto', expected: rule({ path: ['name'], type: 'string', keyset_safe: true, min: { variant: 'Int', '0': 5 } }) },
  // field-rule-full (82 bytes): map16 de 00 15, all 21 ids (oracle recount
  // lines 165-174: header + 79 field bytes). Second recount: 164 hex
  // digits, even.
  { name: 'field-rule-full', type: 'FieldRuleDto', expected: rule({
      path: ['a'], type: 'int', keyset_safe: true, required: true, nullable: false,
      unsigned: true, min: { variant: 'Int', '0': 5 }, max: { variant: 'Int', '0': 9 },
      len: 3, max_len: 7, min_len: 1, one_of: [1, 'x'],
      default: { variant: 'Int', value: 42 }, array_of: 'int', scalar: 's',
      format: 'uuid', compare: { other: ['b'], op: '>' },
      foreign_key: { ref_table: 't', ref_field: 'c', on_delete: 'restrict', on_update: 'no_action' },
      unique: true, auto_now: true, auto_now_add: true }) },
  // select-empty-all (6 bytes): fixmap(2) {0: [All = 00], 1: false}. The
  // Select::all() sub-frame. Recount: 1 + (1 + 2) + 2 = 6. Second recount:
  // 12 hex digits, even.
  { name: 'select-empty-all', type: 'Select', expected: { items: ['all'], distinct: false } },
];
