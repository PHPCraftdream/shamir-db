/**
 * The `QueryValue` adapter (round C4j): the hand-written `Value<String>`
 * data terminal (type alias `QueryValue`, shamir-types
 * `src/types/value.rs`), whose serde impl is fully self-describing —
 * `serialize` (lines 60-95) writes raw scalars, sequences and maps (no
 * variant key anywhere) and `deserialize` (lines 363-370) runs
 * `deserialize_any`. Exact golden slots:
 * - `execute_oracle_tests.rs` line 511: `Null` = `0xc0`;
 * - `inserted_record_tests.rs` line 45: `Int(1)` = `0x01`, lines 28/54:
 *   string-keyed maps with `$` keys verbatim;
 * - `set_op_tests.rs` SET_PLAIN (lines 17-19): `{"qty": 1}` =
 *   `81 a3 "qty" 01` and the scalar key `a1 "k"`.
 *
 * Wire rule (value.rs 60-95 + the visitor 165-318):
 * - `Null` → nil; `Bool` → bool; `Int(i64)` → the rmp shortest signed
 *   form; `F64` → float64 `cb`; `Dec`/`Big`/`Str` → a STRING (the decimal
 *   text for Dec/Big); `Bin` → bin; `List`/`Set` → array; `Map` → map.
 * - decode: a raw `uint64` above `i64::MAX` promotes to `Big`
 *   (`visit_u64`, value.rs 186-195), whose encode is its DECIMAL STRING.
 * - rejects (all the `decode` class: serde `invalid_type`, unmapped by
 *   `entry.rs`): a msgpack ext value (no `visit_ext`), a float32 marker
 *   (no `visit_f32`), an integer/bin/other non-string MAP KEY (the map
 *   visitor decodes `Key = String`, value.rs 285-315).
 *
 * Named-form TS value: the generic `WireValue` tree (null / boolean /
 * number / bigint / string / Uint8Array / arrays / boxed `{ f64 }`),
 * with maps as `{ entries }` in INSERTION order — `TMap` is an IndexMap
 * (shamir-collections lib.rs line 72), so encode preserves wire order and
 * a repeated key keeps its FIRST position with the LAST value.
 */

import { WireStrictError } from '../../../primitives/errors.js';
import type { StrictReader, WireValue } from '../../../primitives/reader.js';
import type { WireWriter } from '../../../primitives/writer.js';
import type { WireDictAdapter } from '../../adapter.js';

const I64_MAX = 9223372036854775807n;

function decodeError(message: string): WireStrictError {
  return new WireStrictError('decode', `QueryValue: ${message}`);
}

/** One normalized QueryValue map entry. */
export interface QueryValueMapEntry {
  readonly key: string;
  value: WireValue;
}

/** True when the value is a normalized QueryValue map tree. */
export function isQueryValueMap(value: unknown): value is { readonly entries: readonly QueryValueMapEntry[] } {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
    && Array.isArray((value as { entries?: unknown }).entries);
}

function isMapMarkerByte(marker: number): boolean {
  return (marker >= 0x80 && marker <= 0x8f) || marker === 0xde || marker === 0xdf;
}

function isArrayMarkerByte(marker: number): boolean {
  return (marker >= 0x90 && marker <= 0x9f) || marker === 0xdc || marker === 0xdd;
}

/** Decode one QueryValue scalar (a non-container marker). */
function readScalar(reader: StrictReader): WireValue {
  const value = reader.readValue();
  if (typeof value === 'object' && value !== null && !Array.isArray(value) && !(value instanceof Uint8Array)) {
    if ('extType' in value) {
      throw decodeError('a msgpack ext value is not a QueryValue');
    }
    if ('f32' in value) {
      throw decodeError('a float32 marker is not a QueryValue');
    }
  }
  if (typeof value === 'bigint' && value > I64_MAX) {
    // visit_u64 promotion (value.rs lines 186-195): above i64::MAX the
    // value becomes Big, whose encode is the DECIMAL STRING.
    return value.toString();
  }
  return value;
}

/** Decode one whole QueryValue tree under the remaining `depth` budget. */
export function readQueryValueTree(reader: StrictReader, depth: number): WireValue {
  const marker = reader.peekByte();
  if (marker === undefined) {
    throw decodeError('MessagePack input ended early');
  }
  if (isMapMarkerByte(marker)) {
    if (depth <= 0) {
      throw decodeError('nested slice depth budget exceeded');
    }
    const count = reader.readMapHeader();
    const positions = new Map<string, number>();
    const entries: QueryValueMapEntry[] = [];
    for (let i = 0; i < count; i += 1) {
      const keyMarker = reader.peekByte();
      if (keyMarker === undefined) {
        throw decodeError('MessagePack input ended early');
      }
      // A bin key is not a str: the Rust `Key = String` map decode rejects
      // it as serde invalid_type (`decode`).
      if (keyMarker === 0xc4 || keyMarker === 0xc5 || keyMarker === 0xc6) {
        throw decodeError('a bin map key is not a QueryValue map key');
      }
      const key = reader.readKey();
      if (typeof key !== 'string') {
        throw decodeError('an integer map key is not a QueryValue map key');
      }
      const value = readQueryValueTree(reader, depth - 1);
      // IndexMap insert semantics (shamir-collections lib.rs line 72): a
      // repeated key keeps its FIRST position and takes the LAST value.
      const existing = positions.get(key);
      if (existing !== undefined) {
        entries[existing]!.value = value;
      } else {
        positions.set(key, entries.length);
        entries.push({ key, value });
      }
    }
    return { entries };
  }
  if (isArrayMarkerByte(marker)) {
    if (depth <= 0) {
      throw decodeError('nested slice depth budget exceeded');
    }
    const count = reader.readArrayHeader();
    const items: WireValue[] = [];
    for (let i = 0; i < count; i += 1) {
      items.push(readQueryValueTree(reader, depth - 1));
    }
    return items;
  }
  return readScalar(reader);
}

/** Encode one QueryValue tree under the remaining `depth` budget. */
export function writeQueryValueTree(writer: WireWriter, value: unknown, depth: number): void {
  if (isQueryValueMap(value)) {
    if (depth <= 0) {
      throw decodeError('nested slice depth budget exceeded');
    }
    for (const entry of value.entries) {
      if (typeof entry.key !== 'string') {
        throw new TypeError('QueryValue map keys must be strings');
      }
    }
    writer.writeMapHeader(value.entries.length);
    for (const entry of value.entries) {
      writer.writeStr(entry.key);
      writeQueryValueTree(writer, entry.value, depth - 1);
    }
    return;
  }
  if (Array.isArray(value)) {
    if (depth <= 0) {
      throw decodeError('nested slice depth budget exceeded');
    }
    writer.writeArrayHeader(value.length);
    for (const item of value) {
      writeQueryValueTree(writer, item, depth - 1);
    }
    return;
  }
  if (value instanceof Uint8Array) {
    // `Bin(Vec<u8>)`: serialize_bytes (value.rs 68-73, `visit_bytes`
    // 201-216); writer.ts 440-447 writes the canonical bin form.
    writer.writeValue(value);
    return;
  }
  if (typeof value === 'object' && value !== null) {
    if ('f64' in value) {
      // `F64(f64)`: serialized as a raw f64 (value.rs 68-73, `visit_f64`
      // 201-216); the boxed `WireF64` form survives the 0xcb marker.
      writer.writeValue(value as { readonly f64: number });
      return;
    }
    // A boxed ext or float32 value has no QueryValue named form (they are
    // decode rejects on the read side too: no `visit_ext` / no `visit_f32`).
    throw new TypeError('QueryValue requires a scalar, array or { entries } map tree');
  }
  if (typeof value === 'bigint' && value > I64_MAX) {
    throw new TypeError('QueryValue Int carries at most i64::MAX');
  }
  // writeValue covers null / boolean / number / bigint / string /
  // Uint8Array with exactly the rmp canonical forms of value.rs 60-95.
  writer.writeValue(value as Parameters<WireWriter['writeValue']>[0]);
}

export const QUERY_VALUE_ADAPTER: WireDictAdapter = {
  typeName: 'QueryValue',

  read(reader, budget) {
    if (budget <= 0) {
      throw decodeError('nested slice depth budget exceeded');
    }
    return readQueryValueTree(reader, budget);
  },

  write(writer, value, budget) {
    if (budget <= 0) {
      throw decodeError('nested slice depth budget exceeded');
    }
    writeQueryValueTree(writer, value, budget);
  },
};
