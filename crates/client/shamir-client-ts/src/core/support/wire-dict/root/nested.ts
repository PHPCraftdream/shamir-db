/**
 * The nested slice codec of the wire dictionary (round C3; round C4a adds the
 * externally tagged enum family): reads and writes
 * the value of any member whose type names a slice type, driven ONLY by the
 * generated tables of `../ids/nested.gen.ts` and the Rust byte rules they
 * pin:
 * - a plain unit enum is the bare unsigned variant index in declaration
 *   order (`indexed_keys.rs` `serialize_unit_variant` → `serialize_u32`);
 *   the named-form value is the snapshot's wire string; an index outside the
 *   table is the `decode` error class of the Rust decoder;
 * - an externally tagged enum (round C4a, `shamir-wire-derive/src/lib.rs`
 *   lines 117-147, pinned by
 *   `converted/read_side/visibility_tests.rs` lines 43-155) is a unit variant
 *   as the bare id (also decodable as the one-entry map `{id: nil}`, oracle
 *   line 151-154), or a struct variant as the one-entry map
 *   `{index: payload-map}` keyed by declaration index; the whole enum site is
 *   parsed by `readExternalEnum` so every error class (invalid-identifier,
 *   invalid-shape, multiple-entries, decode, positional-struct) matches the
 *   Rust decoder INCLUDING inside nested payloads (`entry.rs` maps the
 *   generated visitor's error strings at any depth). The named-form value of
 *   a unit variant is the snapshot's wire string (exactly how C3 returns a
 *   unit enum); the named-form value of a struct variant is the DISCRIMINATED
 *   OBJECT `{ variant: <variant wire name>, ...members }` — the same shape is
 *   accepted on encode, and a string naming a unit variant encodes the bare
 *   id;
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

import { WireStrictError } from '../primitives/errors.js';
import { type RootStructField, readTerminalValue, writeTerminalValue } from './common.js';
import { type StrictReader, readExternalEnum, SLICE_DEPTH_BUDGET, type ExternalEnumVariant } from '../primitives/reader.js';
import { type WireWriter } from '../primitives/writer.js';
import { type SliceCodec, readStructPayload, writeStructPayload } from './payload.js';
import { SLICE_ENUMS, SLICE_EXT_ENUMS, SLICE_NEWTYPES, SLICE_STRUCTS } from '../ids/nested.gen.js';

interface StructTable {
  readonly deny: boolean;
  readonly fields: readonly RootStructField[];
}

/** One variant row of an externally tagged enum table (round C4a). */
interface ExtEnumVariantRow {
  readonly index: number;
  readonly wire: string;
  readonly unit: boolean;
  readonly fields: readonly RootStructField[];
}

/** Generated table of one externally tagged enum of the slice. */
interface ExtEnumTable {
  readonly deny: boolean;
  readonly variants: readonly ExtEnumVariantRow[];
}

const ENUMS: Readonly<Record<string, readonly string[]>> = SLICE_ENUMS;
const NEWTYPES: Readonly<Record<string, string>> = SLICE_NEWTYPES;
// The generated literal infers `serde` as `string[][]`, not the pair tuples of
// `RootStructField`; the double cast is the same one the root tables use.
const STRUCTS = SLICE_STRUCTS as unknown as Readonly<Record<string, StructTable>>;
const EXT_ENUMS = SLICE_EXT_ENUMS as unknown as Readonly<Record<string, ExtEnumTable>>;

/** True when the type names a plain unit enum of the slice. */
export function isSliceEnum(type: string): boolean {
  return type in ENUMS;
}

/** True when the type names an externally tagged enum of the slice (round C4a). */
export function isSliceExtEnum(type: string): boolean {
  return type in EXT_ENUMS;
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
  const extTable = EXT_ENUMS[type];
  if (extTable !== undefined) {
    // The Rust externally tagged grammar (`shamir-wire-derive/src/lib.rs`
    // lines 219-256) via the shared `readExternalEnum` helper: a bare id only
    // for a unit variant, `{id: nil}` decodes a unit variant, a one-entry map
    // `{id: payload}` carries a struct variant, and every error class matches
    // the Rust decoder at ANY depth (`entry.rs` maps the generated visitor's
    // error strings).
    const variants: ExternalEnumVariant<Record<string, unknown>>[] = extTable.variants.map((variant) => {
      if (variant.unit) {
        return { id: variant.index, unit: true as const };
      }
      return {
        id: variant.index,
        unit: false as const,
        readPayload: (payloadReader: StrictReader) => {
          return readStructPayload(payloadReader, variant.fields, SLICE_CODEC, depth - 1, extTable.deny, type);
        },
      };
    });
    const decoded = readExternalEnum(reader, variants, type);
    const row = extTable.variants.find((candidate) => candidate.index === decoded.id);
    if (row === undefined) {
      throw new WireStrictError('decode', `${type} variant id ${decoded.id} outside the declaration order`);
    }
    const payload = decoded.value as Record<string, unknown> | undefined;
    return row.unit ? row.wire : { variant: row.wire, ...(payload ?? {}) };
  }
  const inner = NEWTYPES[type];
  if (inner !== undefined) {
    return readTerminalValue(reader, pseudoField(inner, type));
  }
  const table = STRUCTS[type];
  if (table !== undefined) {
    // Rust parity for the scalar/positional header cases is enforced by
    // `readStructPayload` itself (header read only): a scalar where the keyed
    // nested struct is expected is `decode`, a positional array keeps its
    // `positional-struct` class, and a child member's `invalid-shape` is
    // preserved.
    return readStructPayload(reader, table.fields, SLICE_CODEC, depth - 1, table.deny, type);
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
  const extTable = EXT_ENUMS[type];
  if (extTable !== undefined) {
    // Named-form shape (see the module doc): a unit variant is the bare wire
    // string; a struct variant is the discriminated object
    // `{ variant: <wire>, ...members }`.
    if (typeof value === 'string') {
      const unit = extTable.variants.find((candidate) => candidate.unit && candidate.wire === value);
      if (unit === undefined) {
        throw new TypeError(`${type} requires a unit variant wire name or a "variant"-discriminated object`);
      }
      writer.writeUnsigned(unit.index);
      return;
    }
    if (typeof value !== 'object' || value === null || Array.isArray(value)) {
      throw new TypeError(`${type} requires a unit variant wire name or a "variant"-discriminated object`);
    }
    const record = value as Record<string, unknown>;
    const variantName = record['variant'];
    if (typeof variantName !== 'string') {
      throw new TypeError(`${type} struct-variant value must carry the "variant" discriminator as a string`);
    }
    const row = extTable.variants.find((candidate) => !candidate.unit && candidate.wire === variantName);
    if (row === undefined) {
      throw new TypeError(`${type} requires the "variant" discriminator to name a struct variant`);
    }
    const payload: Record<string, unknown> = { ...record };
    delete payload['variant'];
    writer.writeMapHeader(1);
    writer.writeUnsigned(row.index);
    writeStructPayload(writer, row.fields, payload, SLICE_CODEC, depth - 1);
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
  owns: (type: string) => type in ENUMS || type in EXT_ENUMS || type in NEWTYPES || type in STRUCTS,
  read: readSliceValue,
  write: writeSliceValue,
};

/** The depth budget a root payload reader/writer must hand to the codec. */
export function sliceDepthBudget(): number {
  return SLICE_DEPTH_BUDGET;
}
