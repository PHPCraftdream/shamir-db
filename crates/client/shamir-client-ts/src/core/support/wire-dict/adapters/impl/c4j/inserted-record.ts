/**
 * The `InsertedRecord` adapter (round C4j): the hand-written write-result
 * record terminal (`src/ops/write/inserted_record.rs`). Its serde impl has
 * NO wire-mode branch — the bytes are the SAME in both modes
 * (`inserted_record_tests.rs` lines 15-21), so the wire rule is:
 * - decode: a bare `QueryValue` (lines 106-110; the `id` field is
 *   serialize-only, every decode yields `id: None`);
 * - encode: the map form emits the field map with keys SORTED in code-point
 *   (UTF-8 byte) order (lines 26-70: `pairs.sort_unstable_by_key`); a
 *   non-map value without `id` is the value itself (line 78, golden
 *   `0x01`).
 *
 * Exact golden literals (`inserted_record_tests.rs`):
 * - line 28: `82 a1 "a" 01 a1 "b" 02` (the sorted two-field map);
 * - line 45: `01` (the scalar frame);
 * - line 54: `81 a2 "$x" 01` (`$` keys travel verbatim).
 * The shared JSON vectors are `insertedrecord-map` / `insertedrecord-scalar`.
 *
 * Named-form TS value: the `QueryValue` tree of `./query-value.js` (the
 * decode is EXACTLY the QueryValue decode); the encode sorts the TOP-LEVEL
 * map entries only (the nested member maps stay insertion-ordered — the
 * `QueryValue` IndexMap preserves order and only the `InsertedRecord`
 * serializer sorts).
 */

import type { StrictReader, WireValue } from '../../../primitives/reader.js';
import type { WireWriter } from '../../../primitives/writer.js';
import type { WireDictAdapter } from '../../adapter.js';
import { WireStrictError } from '../../../primitives/errors.js';
import { isQueryValueMap, readQueryValueTree, writeQueryValueTree, type QueryValueMapEntry } from './query-value.js';

/** Rust `str` Ord = code-point order (UTF-8 byte order); `_id` < `a`. */
function compareCodePoints(a: string, b: string): number {
  let i = 0;
  let j = 0;
  while (i < a.length && j < b.length) {
    const ca = a.codePointAt(i)!;
    const cb = b.codePointAt(j)!;
    if (ca !== cb) {
      return ca < cb ? -1 : 1;
    }
    i += ca > 0xffff ? 2 : 1;
    j += cb > 0xffff ? 2 : 1;
  }
  return i < a.length ? 1 : j < b.length ? -1 : 0;
}

function writeInsertedRecordTree(writer: WireWriter, value: unknown, depth: number): void {
  if (isQueryValueMap(value)) {
    // Top-level sort (inserted_record.rs lines 33-34); duplicates are
    // already normalized by the decode.
    const sorted = [...value.entries].sort((a, b) => compareCodePoints(a.key, b.key));
    writeQueryValueTree(writer, { entries: sorted as QueryValueMapEntry[] }, depth);
    return;
  }
  writeQueryValueTree(writer, value, depth);
}

export const INSERTED_RECORD_ADAPTER: WireDictAdapter = {
  typeName: 'InsertedRecord',

  read(reader: StrictReader, budget: number): WireValue {
    if (budget <= 0) {
      throw new WireStrictError('decode', 'InsertedRecord: nested slice depth budget exceeded');
    }
    return readQueryValueTree(reader, budget);
  },

  write(writer: WireWriter, value: unknown, budget: number): void {
    if (budget <= 0) {
      throw new WireStrictError('decode', 'InsertedRecord: nested slice depth budget exceeded');
    }
    writeInsertedRecordTree(writer, value, budget);
  },
};
