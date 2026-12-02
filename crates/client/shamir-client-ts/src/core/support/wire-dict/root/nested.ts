/**
 * The nested slice codec of the wire dictionary (round C3): reads and writes
 * the value of any member whose type names a slice type, driven ONLY by the
 * generated tables of `../ids/nested.gen.ts` and the Rust byte rules they
 * pin:
 * - a plain unit enum is the bare unsigned variant index in declaration
 *   order (`indexed_keys.rs` `serialize_unit_variant` → `serialize_u32`);
 *   the named-form value is the snapshot's wire string; an index outside the
 *   table is the `decode` error class of the Rust decoder;
 * - a transparent newtype is its inner terminal value with no wrapper
 *   (`CursorId`/`RequestExecId` over `u64`, cursor_id.rs; `SecretString` as a
 *   plain string, shamir-types/src/entries/secret.rs);
 * - a plain struct is the keyed member map of its table (recursed through
 *   `readStructPayload`/`writeStructPayload`), rejecting unknown members for
 *   a `deny_unknown_fields` type.
 *
 * The recursion depth bound is computed ONCE from the generated table graph
 * (`sliceDepthBudget()`), never from input; exceeding it is a `decode` error.
 */

import { WireStrictError } from '../errors.js';
import { type RootStructField, readTerminalValue, writeTerminalValue } from './common.js';
import { type StrictReader } from '../reader.js';
import { type WireWriter } from '../writer.js';
import { type SliceCodec, readStructPayload, writeStructPayload } from './payload.js';
import { SLICE_ENUMS, SLICE_NEWTYPES, SLICE_STRUCTS } from '../ids/nested.gen.js';

interface StructTable {
  readonly deny: boolean;
  readonly fields: readonly RootStructField[];
}

const ENUMS: Readonly<Record<string, readonly string[]>> = SLICE_ENUMS;
const NEWTYPES: Readonly<Record<string, string>> = SLICE_NEWTYPES;
// The generated literal infers `serde` as `string[][]`, not the pair tuples of
// `RootStructField`; the double cast is the same one the root tables use.
const STRUCTS = SLICE_STRUCTS as unknown as Readonly<Record<string, StructTable>>;

/** True when the type names a unit enum of the slice. */
export function isSliceEnum(type: string): boolean {
  return type in ENUMS;
}

/** True when the type names a transparent newtype of the slice. */
export function isSliceNewtype(type: string): boolean {
  return type in NEWTYPES;
}

/** True when the type names a plain struct of the slice. */
export function isSliceStruct(type: string): boolean {
  return type in STRUCTS;
}

/** The slice's unit-enum wire names of one enum type (declaration order). */
export function sliceEnumVariants(type: string): readonly string[] {
  const variants = ENUMS[type];
  if (variants === undefined) {
    throw new TypeError(`${type} is not a unit enum of the wire dictionary slice`);
  }
  return variants;
}

function pseudoField(type: string, wire: string): RootStructField {
  return { index: 0, wire, type, option: false, serde: [] };
}

function depthError(what: string): WireStrictError {
  return new WireStrictError('decode', `${what}: nested slice depth budget exceeded`);
}

/** Read one slice-typed value with the remaining `depth` budget. */
export function readSliceValue(reader: StrictReader, type: string, depth: number): unknown {
  if (depth <= 0) {
    throw depthError(type);
  }
  const enumVariants = ENUMS[type];
  if (enumVariants !== undefined) {
    // Rust parity: the declaration index as an unsigned integer; a negative
    // or out-of-range index is the Rust decoder's `decode` class.
    const index = reader.readU64();
    if (index < 0n || index >= BigInt(enumVariants.length)) {
      throw new WireStrictError('decode', `${type} variant index ${index} outside the declaration order`);
    }
    return enumVariants[Number(index)];
  }
  const inner = NEWTYPES[type];
  if (inner !== undefined) {
    return readTerminalValue(reader, pseudoField(inner, type));
  }
  const table = STRUCTS[type];
  if (table !== undefined) {
    try {
      return readStructPayload(reader, table.fields, SLICE_CODEC, depth - 1, table.deny);
    } catch (error) {
      // Rust parity: where the Rust decoder expects a keyed nested struct and
      // finds a scalar (any marker that is neither a map nor a positional
      // array) the mismatch is a `decode` error, NOT `invalid-shape`. The
      // positional-array case keeps its own `positional-struct` class.
      if (error instanceof WireStrictError && error.kind === 'invalid-shape') {
        throw new WireStrictError('decode', `${type} expected a keyed struct payload`);
      }
      throw error;
    }
  }
  throw new TypeError(`${type} is not a slice type of the wire dictionary`);
}

/** Write one slice-typed value with the remaining `depth` budget. */
export function writeSliceValue(writer: WireWriter, type: string, value: unknown, depth: number): void {
  if (depth <= 0) {
    throw new TypeError(`${type}: nested slice depth budget exceeded`);
  }
  const enumVariants = ENUMS[type];
  if (enumVariants !== undefined) {
    if (typeof value !== 'string' || !enumVariants.includes(value)) {
      throw new TypeError(`${type} requires one of the wire variant names ${JSON.stringify(enumVariants)}`);
    }
    writer.writeUnsigned(enumVariants.indexOf(value));
    return;
  }
  const inner = NEWTYPES[type];
  if (inner !== undefined) {
    writeTerminalValue(writer, pseudoField(inner, type), value);
    return;
  }
  const table = STRUCTS[type];
  if (table !== undefined) {
    if (typeof value !== 'object' || value === null || Array.isArray(value)) {
      throw new TypeError(`${type} requires an object named-form value`);
    }
    writeStructPayload(writer, table.fields, value as Record<string, unknown>, SLICE_CODEC, depth - 1);
    return;
  }
  throw new TypeError(`${type} is not a slice type of the wire dictionary`);
}

export const SLICE_CODEC: SliceCodec = {
  owns: (type: string) => type in ENUMS || type in NEWTYPES || type in STRUCTS,
  read: readSliceValue,
  write: writeSliceValue,
};

/**
 * The hard depth bound of the table graph: for every slice type the longest
 * chain of slice-struct members it can contain (unit enums and newtypes
 * count as one level). Root payloads add exactly one more level.
 */
function depthOfType(type: string, seen: Set<string>): number {
  if (seen.has(type)) {
    return 1;
  }
  seen.add(type);
  const table = STRUCTS[type];
  if (table === undefined) {
    return 1;
  }
  let best = 1;
  for (const field of table.fields) {
    if (STRUCTS[field.type] !== undefined) {
      best = Math.max(best, 1 + depthOfType(field.type, seen));
    }
  }
  return best;
}

/** The depth budget a root payload reader/writer must hand to the codec. */
export function sliceDepthBudget(): number {
  let best = 1;
  for (const type of Object.keys(STRUCTS)) {
    best = Math.max(best, depthOfType(type, new Set()));
  }
  return best + 1;
}
