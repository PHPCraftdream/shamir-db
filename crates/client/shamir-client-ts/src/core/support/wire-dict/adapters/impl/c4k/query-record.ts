/**
 * The `QueryRecord` adapter (round C4k): the hand-written read-result record
 * terminal (`src/read/core/query_record.rs` lines 58-159). Serialize is a
 * pure passthrough — `Direct` -> `QueryValue::serialize`, `Inserted` ->
 * `InsertedRecord::serialize`, `IdBytes` -> the msgpack `bin` frame — and
 * deserialize routes `deserialize_any` bytes: a `bin` frame is `IdBytes`
 * and EVERY other self-describing value is `Direct(QueryValue)`.
 * Consequence: `Direct(QueryValue::Bin)` encodes as `bin` but the same
 * bytes decode to `IdBytes` (encode-only slot); numeric and named bytes are
 * byte-identical for every slot.
 *
 * Exact golden literals (`converted/read_side/core/query_record_tests.rs`):
 * - `Direct(Int(7))` = `0x07`, `Null` = `0xc0`, `Str("x")` = `a1 "x"`,
 *   `F64(2.0)` = `cb` + 8 bytes, `List([Null])` = `91 c0`,
 *   `Map({"a": 1})` = `81 a1 "a" 01` (six round-trip slots);
 * - `Direct(Bin([1, 2]))` = `c4 02 01 02` encode-only; the same bytes
 *   decode to `IdBytes([1, 2])` (bin routing test).
 * Big, Dec and Set stay unpinned (no sourced golden exists for their
 * encoder output, query_record_tests.rs header) — enumerated, not silently
 * skipped. The `record` ROOT variant is OUT of THIS adapter's scope: it
 * rides the root DbResponse codec (cursor_roots_tests.rs RECORD_NUMERIC =
 * `81 1b 81 00 07` pins its exact bytes), not the QueryRecord terminal.
 *
 * Named-form TS value: the `QueryValue` tree of `../c4j/query-value.js` for
 * `Direct`/`Inserted` (the `InsertedRecord` top-level sort is the encoder
 * site's own rule and is NOT applied here) or a raw `Uint8Array` for
 * `IdBytes`.
 */

import { WireStrictError } from '../../../primitives/errors.js';
import type { StrictReader, WireValue } from '../../../primitives/reader.js';
import type { WireWriter } from '../../../primitives/writer.js';
import type { WireDictAdapter } from '../../adapter.js';
import { readQueryValueTree, writeQueryValueTree } from '../c4j/query-value.js';

export const QUERY_RECORD_ADAPTER: WireDictAdapter = {
  typeName: 'QueryRecord',

  read(reader: StrictReader, budget: number): WireValue | Uint8Array {
    const marker = reader.peekByte();
    if (marker === undefined) {
      throw new WireStrictError('decode', 'QueryRecord: MessagePack input ended early');
    }
    // deserialize_any routes a bin frame to `IdBytes` (query_record.rs
    // 87-93); every other marker goes to the QueryValue visitor.
    if (marker === 0xc4 || marker === 0xc5 || marker === 0xc6) {
      return reader.readBin();
    }
    if (budget <= 0) {
      throw new WireStrictError('decode', 'QueryRecord: nested slice depth budget exceeded');
    }
    const value = readQueryValueTree(reader, budget);
    // QueryRecord's visit_f64 explicitly refuses non-finite top-level floats
    // (query_record.rs:117-120). QueryValue nested inside containers keeps its
    // own serde visitor semantics; only this deserialize_any root value is gated.
    if (typeof value === 'object' && value !== null && 'f64' in value
      && typeof value.f64 === 'number' && !Number.isFinite(value.f64)) {
      throw new WireStrictError('decode', 'non-finite float in QueryRecord');
    }
    return value;
  },

  write(writer: WireWriter, value: unknown, budget: number): void {
    if (value instanceof Uint8Array) {
      // `IdBytes`: serialize_bytes (query_record.rs 63-65); the canonical
      // bin form of `writer.writeValue`.
      writer.writeValue(value);
      return;
    }
    if (budget <= 0) {
      throw new WireStrictError('decode', 'QueryRecord: nested slice depth budget exceeded');
    }
    writeQueryValueTree(writer, value, budget);
  },
};
