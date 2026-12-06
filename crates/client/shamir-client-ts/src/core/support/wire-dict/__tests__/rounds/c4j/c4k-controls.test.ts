/**
 * Round C4k (task #2030, prompt 277) controls: the adapter wiring of the
 * round, with every class cited to its converted Rust oracle.
 *
 * - `FieldRuleDto`: the flat 21-field wire form (`FieldRuleWire`
 *   declaration order), `deny_unknown_fields` on the decode (`decode`
 *   class; oracle `converted/ddl_side/field_rule_tests.rs`
 *   `field_rule_numeric_simple_oracles_round_trips` lines 290-353 and
 *   `field_rule_numeric_full_round_trip_and_absence` lines 357-446) and the
 *   REQUIRED members `path` and `type` (schema_ops.rs lines 71-73: a map
 *   missing either id is serde `missing_field`, the `decode` class);
 * - the skipped types stay OUT: `ReadQuery`, `QueryResult`,
 *   `AddSchemaRuleOp`, `CreateTableOp`, `SetTableSchemaOp`, `QueryRecord`
 *   (no converted oracle pins its exact numeric bytes — `response_tests.rs`
 *   variant 27 asserts against `wire_encode` and prefix/roundtrip only),
 *   `create_cursor`, `cursor_page`, and the `record` root variant (its
 *   `QueryRecord` payload has no converted exact-byte oracle golden) — see
 *   the round report.
 */

import { describe, expect, it } from 'vitest';

import { StrictReader } from '../../../primitives/reader.js';
import { WireWriter } from '../../../primitives/writer.js';
import { readSliceValue, sliceDepthBudget, writeSliceValue } from '../../../root/nested.js';
import { C4K_NESTED_ACCEPT_VECTORS } from './c4k-standalone-vectors.js';

const DEPTH = sliceDepthBudget();

function bytesOfHex(hex: string): Uint8Array {
  return new Uint8Array((hex.match(/../g) ?? []).map((byte) => Number.parseInt(byte, 16)));
}

function hexOf(bytes: Uint8Array): string {
  return Array.from(bytes).map((byte) => byte.toString(16).padStart(2, '0')).join('');
}

function read(hex: string, type: string): unknown {
  const reader = new StrictReader(bytesOfHex(hex));
  const value = readSliceValue(reader, type, DEPTH);
  reader.finish();
  return value;
}

function write(type: string, value: unknown): string {
  const writer = new WireWriter();
  writeSliceValue(writer, type, value, DEPTH);
  return hexOf(writer.finish());
}

describe('round C4k: the FieldRuleDto adapter', () => {
  it('the four oracle goldens round trip through the slice codec (field_rule_tests.rs 290-446)', () => {
    const failures: string[] = [];
    // Explicit index-signature typing: `row.name: string` must not index a
    // four-key literal under `noImplicitAny` (TS7053).
    const HEXES: Readonly<Record<string, string>> = {
      'field-rule-minimal': '820091a16101a3696e74',
      'field-rule-simple': '840091a46e616d6501a6737472696e6703c30a02',
      'field-rule-keyset-min': '840091a46e616d6501a6737472696e6702c306810005',
      'field-rule-full': 'de00150091a16101a3696e7402c303c304c205c30681000507810009080309070a010b9201a1780c81022a0da3696e740ea1730fa47575696410820091a16201a13e118300a17401a163020112c313c314c3',
    };
    for (const row of C4K_NESTED_ACCEPT_VECTORS.filter((candidate) => candidate.type === 'FieldRuleDto')) {
      const hex = HEXES[row.name]!;
      if (write('FieldRuleDto', read(hex, 'FieldRuleDto')) !== hex) failures.push(row.name);
    }
    expect(failures).toEqual([]);
  });

  it('an unknown member id is the decode class (deny_unknown_fields, FieldRuleWire)', () => {
    // TS-only probe (field_rule_tests.rs lines 559-562): fixmap(3) with the
    // two REQUIRED members present and valid — {0: ["a"], 1: "int",
    // 21: nil} — the unknown trailing id 21 (the first id past
    // `auto_now_add` 20) is `decode`, ISOLATED from the missing-required-
    // member case (a one-member {21: nil} frame without path/type would
    // conflate the two classes).
    expect(() => read('830091a16101a3696e7415c0', 'FieldRuleDto')).toThrowError(
      expect.objectContaining({ kind: 'decode' }),
    );
  });

  it('a string identifier is the invalid-identifier class at the struct site', () => {
    // fixmap(1) {"x": nil} — the numeric decoder reads unsigned ids only;
    // `StrictReader.readIdentifier` throws `invalid-identifier` for a
    // disallowed string marker (reader.ts, after fully parsing the value),
    // matching the Rust oracle class (`field_rule_tests.rs` lines 505-514:
    // string map keys -> `InvalidIdentifier`).
    expect(() => read('81a178c0', 'FieldRuleDto')).toThrowError(expect.objectContaining({ kind: 'invalid-identifier' }));
  });

  it('a map missing the REQUIRED path or type member is the decode class (schema_ops.rs 71-73)', () => {
    // fixmap(1) {1: "int"} — `path` (id 0) absent: serde `missing_field`.
    expect(() => read('8101a3696e74', 'FieldRuleDto')).toThrowError(expect.objectContaining({ kind: 'decode' }));
    // fixmap(1) {0: ["a"]} — `type` (id 1) absent: serde `missing_field`.
    expect(() => read('810091a161', 'FieldRuleDto')).toThrowError(expect.objectContaining({ kind: 'decode' }));
    // fixmap(2) {2: true, 3: true} — BOTH required members absent.
    expect(() => read('8202c303c3', 'FieldRuleDto')).toThrowError(expect.objectContaining({ kind: 'decode' }));
  });
});
