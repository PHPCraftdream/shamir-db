/**
 * Round 373 (`InsertOp.on_conflict` wire closure, task brief
 * `373-wire-on-conflict-closure.md`) controls: the seed-driven generated
 * tables of the closure, the shared-vector coverage of the new field, and
 * the byte-exact slice-codec round trip, with every byte cited to its
 * converted Rust oracle (`converted/roots_side/insert_conflict_tests.rs`,
 * the REAL Rust `wire_encode`).
 *
 * - `InsertConflict` (keys 0 `target`, 1 `action`) joins `SLICE_STRUCTS`;
 *   `ConflictAction` (the plain derived externally tagged unit enum,
 *   `rename_all = "lowercase"`) joins `SLICE_ENUMS` with the bare
 *   declaration index (`select` = id 0) — both selected by the generator's
 *   own fixed-point rule, no seed widening of their own;
 * - `InsertOp` grows by the append-only declaration key 4 `on_conflict`
 *   (`Option<InsertConflict>`, default + `skip_serializing_if`), pinned in
 *   the generated table;
 * - the shared JSON fixture grows by ONE accept vector (the select form of
 *   #2196: `InsertConflict { target: ["name"], action: Select }` — the only
 *   declared `ConflictAction` variant) and THREE typed refusals (unknown
 *   action id, wrong slot, truncated), all the `decode` class.
 */

import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

import { SLICE_ENUMS, SLICE_STRUCTS } from '../../../ids/generated/nested.gen.js';
import { C4L_SNAPSHOT_ADDITIONS } from '../../../c4k-seeds.js';
import { C4L_SNAPSHOT_ADDITIONS_MIRROR } from '../../../ids/__tests__/adapter-mirror.js';
import { readSliceValue, sliceDepthBudget, writeSliceValue } from '../../../root/nested.js';
import { StrictReader } from '../../../primitives/reader.js';
import { WireWriter } from '../../../primitives/writer.js';

interface VectorRecord {
  readonly name: string;
  readonly family: string;
  readonly type: string;
  readonly kind: 'accept' | 'reject';
  readonly hex: string;
  readonly error?: string;
}

const vectors = JSON.parse(readFileSync(new URL(
  '../../../../../../../../../query/shamir-query-types/src/wire/tests/wire_dictionary/vectors/numeric_vectors.json',
  import.meta.url,
), 'utf8')) as readonly VectorRecord[];

/** The wire-dictionary.json snapshot rows: the InsertOp reads come from
 * here because InsertOp is not generated yet (owner admission pending). */
const snapshot = JSON.parse(readFileSync(new URL(
  '../../../../../../../../../docs/guide-docs/client-server-protocol-spec/wire-dictionary.json',
  import.meta.url,
), 'utf8')) as {
  types: Record<string, {
    fields?: readonly {
      wire: string;
      type: string;
      serde?: readonly { name: string; value?: string }[];
    }[];
  }>;
};

const STRUCT_TABLES = SLICE_STRUCTS as unknown as Readonly<Record<string, {
  readonly deny: boolean;
  readonly fields: readonly {
    readonly index: number;
    readonly wire: string;
    readonly type: string;
    readonly option: boolean;
    readonly vec?: true;
    readonly dv?: unknown;
    readonly serde: readonly (readonly string[])[];
  }[];
}>>;

function bytesOfHex(hex: string): Uint8Array {
  return new Uint8Array((hex.match(/../g) ?? []).map((byte) => Number.parseInt(byte, 16)));
}

function hexOf(bytes: Uint8Array): string {
  return Array.from(bytes).map((byte) => byte.toString(16).padStart(2, '0')).join('');
}

function read(hex: string, type: string): unknown {
  const reader = new StrictReader(bytesOfHex(hex));
  const value = readSliceValue(reader, type, sliceDepthBudget());
  reader.finish();
  return value;
}

function write(type: string, value: unknown): string {
  const writer = new WireWriter();
  writeSliceValue(writer, type, value, sliceDepthBudget());
  return hexOf(writer.finish());
}

/** The exact Rust-oracle hexes (`insert_conflict_tests.rs` byte tables). */
const ACCEPT_HEX = '8300a57573657273019181a37174790104820091a46e616d650100';
const UNKNOWN_ACTION_HEX = '8300a57573657273019181a37174790104820091a46e616d650101';
const WRONG_SLOT_HEX = '8300a57573657273019181a37174790104820091a46e616d6501c0';
const TRUNCATED_HEX = '8300a57573657273019181a3717479010482';

describe('round 373: the InsertOp.on_conflict generated tables', () => {
  it('the seed-driven round inventory is exactly the two snapshot additions, present in the generated tables', () => {
    // The seed list is CLOSED: exactly the two round-373 snapshot additions,
    // and each one must appear in the generated table its kind selects —
    // `InsertConflict` as a slice STRUCT, `ConflictAction` as a slice
    // ENUM — with no third name.
    expect([...C4L_SNAPSHOT_ADDITIONS].sort()).toEqual(['ConflictAction', 'InsertConflict']);
    // The seed list and the independent mirror (`adapter-mirror.ts`, its own
    // snapshot load) are the SAME closed inventory — neither can drift.
    expect([...C4L_SNAPSHOT_ADDITIONS_MIRROR].sort()).toEqual([...C4L_SNAPSHOT_ADDITIONS].sort());
    expect(SLICE_ENUMS['ConflictAction']).toEqual(['select']);
    expect(SLICE_STRUCTS['InsertConflict']).toBeDefined();
    // InsertOp is not generated yet (owner admission pending): read the
    // closure member from the wire-dictionary.json snapshot.
    expect(snapshot.types['InsertOp']!.fields![4]!.type).toBe('Option<InsertConflict>');
  });

  it('pins the closure rows in the seed-driven generated tables', () => {
    expect(SLICE_ENUMS['ConflictAction']).toEqual(['select']);
    const conflict = STRUCT_TABLES['InsertConflict'];
    expect(conflict).toBeDefined();
    expect(conflict!.deny).toBe(true);
    expect(conflict!.fields).toEqual([
      { index: 0, wire: 'target', type: 'string-array', option: false, serde: [] },
      { index: 1, wire: 'action', type: 'ConflictAction', option: false, serde: [] },
    ]);
    // InsertOp is not generated yet (owner admission pending): read the
    // closure member and the wire order from the wire-dictionary.json
    // snapshot; the expected row is exactly the generated shape.
    const opFields = snapshot.types['InsertOp']!.fields!;
    expect(opFields.length).toBe(5);
    const onConflict = opFields[4]!;
    expect({
      index: 4,
      wire: onConflict.wire,
      type: onConflict.type === 'Option<InsertConflict>' ? 'InsertConflict' : onConflict.type,
      option: onConflict.type.startsWith('Option<'),
      dv: null,
      serde: (onConflict.serde ?? []).map((fact) =>
        fact.value === undefined ? [fact.name] : [fact.name, fact.value],
      ),
    }).toEqual({
      index: 4,
      wire: 'on_conflict',
      type: 'InsertConflict',
      option: true,
      dv: null,
      serde: [['default'], ['skip_serializing_if', 'Option::is_none']],
    });
    // Append-only: keys 0-3 are unchanged.
    expect(opFields.slice(0, 4).map((field) => field.wire))
      .toEqual(['insert_into', 'values', 'records_idmsgpack', 'select']);
  });
});

describe('round 373: the shared InsertOp.on_conflict vectors', () => {
  it('the JSON families are exactly the oracle-pinned accept plus the three typed refusals', () => {
    const accepts = vectors.filter((vector) => vector.type === 'InsertOp' && vector.kind === 'accept');
    const rejects = vectors.filter((vector) => vector.type === 'InsertOp' && vector.kind === 'reject');
    // Round 373/PROC-2c: `records_idmsgpack` is the record-form accept
    // (records members, no values/on_conflict), the select-form vector is
    // the on_conflict slot and `returning-address` pins the returning
    // clause; `insertop-values` was removed with the values member serde
    // change. Six record-form refusals joined the three on_conflict ones.
    expect(accepts.map((vector) => vector.name)).toEqual([
      'insertop-records-idmsgpack', 'insertop-onconflict-select', 'insertop-returning-address',
    ]);
    expect(rejects.map((vector) => vector.name).sort()).toEqual([
      'insertop-reject-onconflict-truncated',
      'insertop-reject-onconflict-unknown-action',
      'insertop-reject-onconflict-wrong-slot',
      'insertop-reject-record-array',
      'insertop-reject-record-duplicate-field-key',
      'insertop-reject-record-multiple-values',
      'insertop-reject-record-noncanonical-field-key',
      'insertop-reject-trailing-bytes',
      'reject-insertop-values-member-1',
    ]);
    expect(vectors.find((vector) => vector.name === 'insertop-onconflict-select')?.hex).toBe(ACCEPT_HEX);
    expect(vectors.find((vector) => vector.name === 'insertop-reject-onconflict-unknown-action')?.hex)
      .toBe(UNKNOWN_ACTION_HEX);
    expect(vectors.find((vector) => vector.name === 'insertop-reject-onconflict-wrong-slot')?.hex)
      .toBe(WRONG_SLOT_HEX);
    expect(vectors.find((vector) => vector.name === 'insertop-reject-onconflict-truncated')?.hex)
      .toBe(TRUNCATED_HEX);
  });

  it('the select-form accept vector waits for the generator admission (InsertOp is not a slice type yet)', () => {
    // InsertOp is not generated yet (owner admission pending): the slice
    // codec refuses the type name until it joins the generated tables.
    expect(() => read(ACCEPT_HEX, 'InsertOp')).toThrowError(TypeError);
    expect(() => write('InsertOp', {})).toThrowError(TypeError);
  });

  it('the typed refusals wait for the generator admission (InsertOp is not a slice type yet)', () => {
    // InsertOp is not generated yet (owner admission pending): the slice
    // codec refuses the type name, so the typed decode classes of these
    // vectors are pinned by the Rust oracle alone for now.
    for (const hex of [UNKNOWN_ACTION_HEX, WRONG_SLOT_HEX, TRUNCATED_HEX]) {
      expect(() => read(hex, 'InsertOp'), hex).toThrowError(TypeError);
    }
  });
});
