/**
 * Round C4m (task #2030) nested-batch oracles, byte-exact against the REAL
 * Rust goldens of `crates/query/shamir-query-types/src/wire/codec/tests/
 * derive/converted/roots_side/request_tests.rs` 560-617
 * (`SUB_BATCH_OP_NUMERIC` 55 B, `FOR_EACH_OP_NUMERIC` 62 B,
 * `BATCH_OP_BATCH_NUMERIC` 57 B, `BATCH_OP_FOR_EACH_NUMERIC` 64 B) and
 * `write_ops/for_each_op_tests.rs` 82-127 (the two over-hole frames,
 * 101/103 bytes) with the typed refusals of 138-200.
 */

import { describe, expect, it } from 'vitest';

import { WireStrictError } from '../../primitives/errors.js';
import { sliceDepthBudget, readSliceValue, writeSliceValue } from '../../root/nested.js';
import { StrictReader } from '../../primitives/reader.js';
import { WireWriter } from '../../primitives/writer.js';

/** request_tests.rs 572-577: the 53-byte empty-queries batch. */
const INNER_BATCH = [
  0x86, 0x00, 0xc0, 0x02, 0xc2, 0x07, 0x80, 0x08, 0xc2, 0x0a, 0x8a, 0x00, 0x32, 0x01, 0x0a, 0x02,
  0x1e, 0x03, 0xce, 0x00, 0xa0, 0x00, 0x00, 0x04, 0x04, 0x05, 0xcd, 0x03, 0xe8, 0x06, 0xcd, 0x27,
  0x10, 0x07, 0xce, 0x00, 0x0f, 0x42, 0x40, 0x08, 0xce, 0x00, 0x01, 0x86, 0xa0, 0x09, 0xce, 0x00,
  0x0f, 0x42, 0x40, 0x0c, 0x00,
];
/** request_tests.rs 582-587: SubBatchOp {batch} = 55 bytes. */
const SUB_BATCH_OP = [0x81, 0x00, ...INNER_BATCH];
/** request_tests.rs 592-597: ForEachOp over=Int(7) bind_row "p" = 62 bytes. */
const FOR_EACH_OP = [0x83, 0x00, 0x81, 0x02, 0x07, 0x01, 0xa1, 0x70, 0x02, ...INNER_BATCH];
/** request_tests.rs 602-607: BatchOp::Batch = `81 42` + SubBatchOp = 57 B. */
const BATCH_OP_BATCH = [0x81, 0x42, ...SUB_BATCH_OP];
/** request_tests.rs 612-617: BatchOp::ForEach = `81 43` + ForEachOp = 64 B. */
const BATCH_OP_FOR_EACH = [0x81, 0x43, ...FOR_EACH_OP];

function bytes(array: readonly number[]): Uint8Array {
  return new Uint8Array(array);
}

function hexOf(value: Uint8Array): string {
  return Array.from(value).map((byte) => byte.toString(16).padStart(2, '0')).join('');
}

function readSlice(array: readonly number[], type: string): unknown {
  const reader = new StrictReader(bytes(array));
  const value = readSliceValue(reader, type, sliceDepthBudget());
  reader.finish();
  return value;
}

function writeSlice(type: string, value: unknown): string {
  const writer = new WireWriter();
  writeSliceValue(writer, type, value, sliceDepthBudget());
  return hexOf(writer.finish());
}

describe('round C4m: the nested batch component', () => {
  it('SubBatchOp {batch} (55 B) and BatchOp::Batch (57 B) round trip the goldens exactly', () => {
    expect(SUB_BATCH_OP.length).toBe(55);
    expect(BATCH_OP_BATCH.length).toBe(57);
    const sub = readSlice(SUB_BATCH_OP, 'SubBatchOp') as Record<string, unknown>;
    expect(sub['bind']).toEqual({});
    expect(typeof (sub['batch'] as Record<string, unknown>)['queries']).toBe('object');
    expect(writeSlice('SubBatchOp', sub)).toBe(hexOf(bytes(SUB_BATCH_OP)));
    const op = readSlice(BATCH_OP_BATCH, 'BatchOp') as Record<string, unknown>;
    expect(op['variant']).toBe('batch');
    expect(writeSlice('BatchOp', op)).toBe(hexOf(bytes(BATCH_OP_BATCH)));
  });

  it('ForEachOp (62 B) and BatchOp::ForEach (64 B) round trip the goldens exactly', () => {
    expect(FOR_EACH_OP.length).toBe(62);
    expect(BATCH_OP_FOR_EACH.length).toBe(64);
    const each = readSlice(FOR_EACH_OP, 'ForEachOp') as Record<string, unknown>;
    expect(each['bind_row']).toBe('p');
    expect(each['over']).toEqual({ variant: 'Int', value: 7 });
    expect(writeSlice('ForEachOp', each)).toBe(hexOf(bytes(FOR_EACH_OP)));
    const op = readSlice(BATCH_OP_FOR_EACH, 'BatchOp') as Record<string, unknown>;
    expect(op['variant']).toBe('for_each');
    expect(writeSlice('BatchOp', op)).toBe(hexOf(bytes(BATCH_OP_FOR_EACH)));
  });

  it('the over holes of for_each_op_tests.rs (101/103 B) round trip exactly', () => {
    // over = String("x") = {5: a"x"}; over = Param("p") = {12: {0: a"p"}} —
    // prefix golden + the FRAME C batch tail (for_each_op_tests.rs 96-110),
    // whose tail here is the identical-shape INNER_BATCH golden.
    const frameA = [0x83, 0x00, 0x81, 0x05, 0xa1, 0x78, 0x01, 0xa3, 0x72, 0x6f, 0x77, 0x02, ...INNER_BATCH];
    const frameB = [0x83, 0x00, 0x81, 0x0c, 0x81, 0x00, 0xa1, 0x70, 0x01, 0xa3, 0x72, 0x6f, 0x77, 0x02, ...INNER_BATCH];
    const valueA = readSlice(frameA, 'ForEachOp') as Record<string, unknown>;
    expect(valueA['bind_row']).toBe('row');
    expect(valueA['over']).toEqual({ variant: 'String', value: 'x' });
    expect(writeSlice('ForEachOp', valueA)).toBe(hexOf(bytes(frameA)));
    const valueB = readSlice(frameB, 'ForEachOp') as Record<string, unknown>;
    expect(valueB['over']).toEqual({ variant: 'Param', name: 'p' });
    expect(writeSlice('ForEachOp', valueB)).toBe(hexOf(bytes(frameB)));
  });

  it('refuses the for_each_op_tests.rs typed-error frames', () => {
    // Undeclared member id 3 (deny_unknown_fields) -> decode.
    const unknown = [0x84, 0x00, 0x81, 0x05, 0xa1, 0x78, 0x01, 0xa3, 0x72, 0x6f, 0x77, 0x02, ...INNER_BATCH, 0x03, 0xc0];
    try {
      readSlice(unknown, 'ForEachOp');
      expect.unreachable();
    } catch (error) {
      expect((error as WireStrictError).kind).toBe('decode');
    }
    // Wrong member type: uint where the bind_row string lives -> decode.
    const wrongBind = [0x83, 0x00, 0x81, 0x05, 0xa1, 0x78, 0x02, ...INNER_BATCH, 0x01, 0x00];
    try {
      readSlice(wrongBind, 'ForEachOp');
      expect.unreachable();
    } catch (error) {
      expect((error as WireStrictError).kind).toBe('decode');
    }
    // Trailing bytes -> decode; a scalar at the struct site -> decode.
    const trailing = [0x83, 0x00, 0x81, 0x05, 0xa1, 0x78, 0x01, 0xa3, 0x72, 0x6f, 0x77, 0x02, ...INNER_BATCH, 0xff];
    try {
      readSlice(trailing, 'ForEachOp');
      expect.unreachable();
    } catch (error) {
      expect((error as WireStrictError).kind).toBe('decode');
    }
    try {
      readSlice([0xc0], 'ForEachOp');
      expect.unreachable();
    } catch (error) {
      expect((error as WireStrictError).kind).toBe('decode');
    }
  });

  it('SubBatchOp refuses a missing batch, an unknown member and a wrong slot', () => {
    // Missing `batch` (id 0, no Rust default) -> decode.
    try {
      readSlice([0x81, 0x01, 0x80], 'SubBatchOp');
      expect.unreachable();
    } catch (error) {
      expect((error as WireStrictError).kind).toBe('decode');
    }
    // Unknown member id 2 -> decode (deny_unknown_fields).
    try {
      readSlice([0x82, 0x00, ...SUB_BATCH_OP.slice(2), 0x02, 0xc0], 'SubBatchOp');
      expect.unreachable();
    } catch (error) {
      expect((error as WireStrictError).kind).toBe('decode');
    }
    // Wrong slot: nil where the batch struct lives -> decode.
    try {
      readSlice([0x81, 0x00, 0xc0], 'SubBatchOp');
      expect.unreachable();
    } catch (error) {
      expect((error as WireStrictError).kind).toBe('decode');
    }
  });
});
