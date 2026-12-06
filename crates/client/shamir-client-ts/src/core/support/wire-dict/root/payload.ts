/**
 * The keyed struct-payload engine of the root codec (C1/C2/C3): reads and
 * writes the member map of a payload variant from its GENERATED field table
 * (declaration-index keys, `option` nil handling, pinned Rust `default`
 * values, `skip_serializing_if` omission, nested slice recursion through the
 * optional `SliceCodec`, `deny_unknown_fields`), and builds the per-variant
 * reader/encoder tables of a root.
 */

import { WireStrictError } from '../primitives/errors.js';
import { MAX_SKIP_DEPTH, SLICE_DEPTH_BUDGET, type StrictReader } from '../primitives/reader.js';
import { type WireWriter } from '../primitives/writer.js';
import {
  NIL,
  type RootPayloadFieldTables,
  type RootStructField,
  readTerminalValue,
  writeTerminalValue,
} from './common.js';

/**
 * The nested slice codec: reads and writes the value of a member whose type
 * names a slice type (a unit enum by its wire name, a transparent newtype by
 * its inner terminal, a plain struct by its member table). Implemented in
 * `./nested.ts` over the generated tables; `depth` is the remaining nesting
 * budget, never derived from input.
 */
export interface SliceCodec {
  readonly owns: (type: string) => boolean;
  readonly read: (reader: StrictReader, type: string, depth: number) => unknown;
  readonly write: (writer: WireWriter, type: string, value: unknown, depth: number) => void;
}

export type RootPayloadReader = (reader: StrictReader) => Record<string, unknown>;
export type RootPayloadEncoder = (writer: WireWriter, value: Record<string, unknown>) => void;
export type RootPayloadReaders = Readonly<Record<string, RootPayloadReader>>;
export type RootPayloadEncoders = Readonly<Record<string, RootPayloadEncoder>>;

/**
 * The pinned Rust `default` value of one member, copied when it is an array:
 * the generated table row is a shared frozen module constant, so handing the
 * raw array to a caller would let one decode/encode mutate every later
 * application of the same default (regression-tested in `root.test.ts`).
 */
function defaultValue(field: RootStructField): unknown {
  const dv = field.dv;
  return Array.isArray(dv) ? [...dv] : dv;
}

/**
 * The unwrapped base value of one member: a nested slice type (through the
 * slice codec, `Vec` as an array of slice values) or a terminal.
 */
function readBaseValue(reader: StrictReader, field: RootStructField, codec: SliceCodec | undefined, depth: number): unknown {
  if (codec !== undefined && codec.owns(field.type)) {
    if (field.vec === true) {
      const count = reader.readArrayHeader();
      const items: unknown[] = [];
      for (let i = 0; i < count; i += 1) {
        items.push(codec.read(reader, field.type, depth));
      }
      return items;
    }
    return codec.read(reader, field.type, depth);
  }
  if (field.vec === true) {
    const count = reader.readArrayHeader();
    const items: unknown[] = [];
    for (let i = 0; i < count; i += 1) {
      items.push(readTerminalValue(reader, { ...field, vec: undefined }));
    }
    return items;
  }
  return readTerminalValue(reader, field);
}

/**
 * The pinned members carrying the `deserialize_fts_tokenizer` Rust value
 * validator (`admin/types/ddl/index_ops.rs` lines 147-161):
 * `valid_fts_tokenizer` rejects every string outside this closed list at
 * DECODE time with a `custom` serde error (the wire `decode` class), pinned
 * by the oracle `create_index_op_rejects_unknown_tokenizer`
 * (`converted/ddl_side/create_index_op_tests.rs` lines 269-282). Round C4j2:
 * the ONLY value-validating `deserialize_with` fact implemented by the
 * codec — the other pinned facts stay byte-neutral. Serialization has no
 * validator (the Rust encoder accepts any string), so the write side stays
 * permissive and the accepted forms stay canonical accept vectors.
 */
const PINNED_FTS_TOKENIZERS: ReadonlySet<string> = new Set([
  'whitespace', 'unicode', 'ngram', 'ngram3', 'stemmed_en',
]);

/** True when the field carries the pinned `deserialize_fts_tokenizer` fact. */
function pinsFtsTokenizer(field: RootStructField): boolean {
  return field.serde.some((fact) => fact[0] === 'deserialize_with' && fact[1] === 'deserialize_fts_tokenizer');
}

/** Read one field value: an option may be nil (`null`), a required member may not.
 * Exported for the NEWTYPE-variant payload engine of `./nested.ts` (round
 * C4c-1): a newtype variant's `{id: payload}` payload is exactly one such
 * field value. */
export function readFieldValue(reader: StrictReader, field: RootStructField, codec: SliceCodec | undefined, depth: number): unknown {
  if (field.option && reader.peekByte() === NIL) {
    reader.readNil();
    return null;
  }
  const value = readBaseValue(reader, field, codec, depth);
  // Round C4j2 decode-time parity: `deserialize_fts_tokenizer` rejects an
  // unknown tokenizer string with the `decode` class
  // (`create_index_op_rejects_unknown_tokenizer`, oracle lines 269-282;
  // `valid_fts_tokenizer`, index_ops.rs 147-161). Nil (the `None`) was
  // returned above, so only the present string form is validated.
  if (pinsFtsTokenizer(field) && typeof value === 'string' && !PINNED_FTS_TOKENIZERS.has(value)) {
    throw new WireStrictError('decode', `fts_tokenizer: unknown value '${value}'`);
  }
  return value;
}

export function readStructPayload(
  reader: StrictReader,
  fields: readonly RootStructField[],
  codec?: SliceCodec,
  depth = SLICE_DEPTH_BUDGET,
  denyUnknownFields = false,
  what = 'struct',
): Record<string, unknown> {
  let count: number;
  try {
    count = reader.readStructHeader();
  } catch (error) {
    // Rust parity: where the decoder expects the keyed struct map and finds a
    // SCALAR (any marker that is neither a map nor a positional array), the
    // mismatch is a `decode` error, NOT `invalid-shape`. The positional-array
    // case keeps its own `positional-struct` class (`readStructHeader` raises
    // it before this conversion applies), so it passes through untouched.
    if (error instanceof WireStrictError && error.kind === 'invalid-shape') {
      throw new WireStrictError('decode', 'wire struct must be a keyed map, not a scalar');
    }
    throw error;
  }
  const seen = new Set<number>();
  const values = new Map<number, unknown>();
  for (let i = 0; i < count; i += 1) {
    const key = reader.readIdentifier(what);
    // Rust parity: a derived struct without `deny_unknown_fields` ignores an
    // unsigned member no field owns (its value is still fully parsed).
    const field = typeof key === 'number' ? fields.find((candidate) => candidate.index === key) : undefined;
    if (typeof key !== 'number' || field === undefined) {
      if (denyUnknownFields) {
        throw new WireStrictError('decode', `struct denies the unknown member index ${String(key)}`);
      }
      reader.skipValue(MAX_SKIP_DEPTH, what);
      continue;
    }
    // A repeated member is serde's `duplicate_field`, a `decode` error.
    if (seen.has(key)) {
      throw new WireStrictError('decode', `duplicate struct field index ${key}`);
    }
    seen.add(key);
    values.set(key, readFieldValue(reader, field, codec, depth));
  }
  const out: Record<string, unknown> = {};
  for (const field of fields) {
    if (!seen.has(field.index)) {
      // serde's derive resolves an ABSENT member through `missing_field`,
      // which succeeds for `Option<T>` (decoded here as `null`) and for a
      // member with a pinned Rust `default` (`dv`); anything else is
      // `missing field` — a `decode` error. A DOUBLE-OPTION member (round
      // grammar) leaves the named-form key ABSENT for the outer `None` so
      // the three wire states stay distinguishable (no `dv` is emitted for
      // it; buffer_config_tests.rs PATCH_EMPTY line 184).
      if (field.dv !== undefined) {
        out[field.wire] = defaultValue(field);
        continue;
      }
      if (field.option) {
        if (field.double === true) continue;
        out[field.wire] = null;
        continue;
      }
      throw new WireStrictError('decode', `missing struct field "${field.wire}" at index ${field.index}`);
    }
    out[field.wire] = values.get(field.index);
  }
  return out;
}

/** The `skip_serializing_if` predicate of a member, pinned byte for byte:
 * `Option::is_none`, `is_false` (`!*b`, db_ops.rs), `Vec::is_empty` and
 * `FkAction::is_no_action` (fk_action.rs). Without a fact the member is
 * always written (a plain `Option` `None` as nil). A DOUBLE-OPTION member
 * (round grammar) skips ONLY the absent key (raw `undefined` — the outer
 * `None`, a member hole); a present `null` is `Some(None)` and is WRITTEN
 * as nil (buffer_config_tests.rs PATCH_TTL_NULL line 187). */
function skippedMember(field: RootStructField, raw: unknown): boolean {
  if (field.double === true) {
    return raw === undefined;
  }
  for (const fact of field.serde) {
    if (fact[0] !== 'skip_serializing_if') continue;
    const predicate = fact[1];
    if (predicate === 'Option::is_none') {
      return raw === null || raw === undefined;
    }
    if (predicate === 'is_false') {
      return raw === false;
    }
    if (predicate === 'Vec::is_empty') {
      return Array.isArray(raw) && raw.length === 0;
    }
    if (predicate === 'FkAction::is_no_action') {
      return raw === 'no_action';
    }
    throw new TypeError(`struct field "${field.wire}" has an unpinned skip_serializing_if predicate`);
  }
  return false;
}

/** The unwrapped base value of one member (slice codec or terminal). Exported
 * for the NEWTYPE-variant payload engine of `./nested.ts` (round C4c-1). */
export function writeBaseValue(writer: WireWriter, field: RootStructField, raw: unknown, codec: SliceCodec | undefined, depth: number): void {
  if (codec !== undefined && codec.owns(field.type)) {
    if (field.vec === true) {
      if (!Array.isArray(raw)) {
        throw new TypeError(`struct field "${field.wire}" requires an array of ${field.type}`);
      }
      writer.writeArrayHeader(raw.length);
      for (const item of raw) {
        codec.write(writer, field.type, item, depth);
      }
      return;
    }
    codec.write(writer, field.type, raw, depth);
    return;
  }
  if (field.vec === true) {
    if (!Array.isArray(raw)) {
      throw new TypeError(`struct field "${field.wire}" requires an array`);
    }
    writer.writeArrayHeader(raw.length);
    for (const item of raw) {
      writeTerminalValue(writer, { ...field, vec: undefined }, item);
    }
    return;
  }
  writeTerminalValue(writer, field, raw);
}

export function writeStructPayload(
  writer: WireWriter,
  fields: readonly RootStructField[],
  value: Record<string, unknown>,
  codec?: SliceCodec,
  depth = Number.MAX_SAFE_INTEGER,
): void {
  const declared = new Set(fields.map((field) => field.wire));
  for (const key of Object.keys(value)) {
    if (!declared.has(key)) {
      throw new WireStrictError('invalid-shape', `named-form value has undeclared struct field "${key}"`);
    }
  }
  // The Rust payload struct serializes every member EXCEPT the ones its
  // `skip_serializing_if` fires on; a skipped member is omitted, never nil
  // (indexed_keys.rs writes the map header eagerly, so the written count is
  // the number of entries actually emitted).
  const entries: { field: RootStructField; raw: unknown }[] = [];
  for (const field of fields) {
    const present = field.wire in value;
    let raw = value[field.wire];
    if (!present) {
      if (field.dv !== undefined) {
        raw = defaultValue(field);
      } else if (field.option) {
        raw = undefined;
      } else {
        throw new WireStrictError('invalid-shape', `named-form value is missing struct field "${field.wire}"`);
      }
    }
    if (skippedMember(field, raw)) {
      continue;
    }
    entries.push({ field, raw });
  }
  writer.writeMapHeader(entries.length);
  for (const { field, raw } of entries) {
    writer.writeUnsigned(field.index);
    // Only an `Option<T>` member explicitly null/undefined (or absent, in
    // the no-`dv` case above) is `None` and serializes as nil; a required
    // member with null/undefined flows to its typed writer and is rejected.
    if (field.option && (raw === null || raw === undefined)) {
      writer.writeNil();
      continue;
    }
    writeBaseValue(writer, field, raw, codec, depth);
  }
}

/** Build the payload readers of a root from its generated field tables. */
export function payloadReadersFromTables(
  tables: RootPayloadFieldTables,
  codec?: SliceCodec,
  depth = SLICE_DEPTH_BUDGET,
): RootPayloadReaders {
  const readers: Record<string, RootPayloadReader> = {};
  for (const [wire, fields] of Object.entries(tables)) {
    readers[wire] = (reader: StrictReader) => readStructPayload(reader, fields, codec, depth, false, wire);
  }
  return readers;
}

/** Build the payload encoders of a root from its generated field tables. */
export function payloadEncodersFromTables(
  tables: RootPayloadFieldTables,
  codec?: SliceCodec,
  depth?: number,
): RootPayloadEncoders {
  const encoders: Record<string, RootPayloadEncoder> = {};
  for (const [wire, fields] of Object.entries(tables)) {
    encoders[wire] = (writer: WireWriter, value: Record<string, unknown>) => writeStructPayload(writer, fields, value, codec, depth);
  }
  return encoders;
}

/**
 * The payload readers of a root's seeded NEWTYPE-over-slice-enum variants
 * (round C4d, `DB_REQUEST_PAYLOAD_ENUMS`): the variant payload IS the slice
 * enum value — the one-entry root map is `{root_id: <enum bytes>}`, with NO
 * synthetic member wrapper — and its named form is the enum's
 * `{ variant, ...members }` discriminated object, exactly what
 * `readSliceValue`/`writeSliceValue` produce for an externally tagged enum.
 */
export function payloadEnumReadersFromTables(
  tables: Readonly<Record<string, string>>,
  codec: SliceCodec,
  depth = SLICE_DEPTH_BUDGET,
): RootPayloadReaders {
  const readers: Record<string, RootPayloadReader> = {};
  for (const [wire, type] of Object.entries(tables)) {
    readers[wire] = (reader: StrictReader) => codec.read(reader, type, depth) as Record<string, unknown>;
  }
  return readers;
}

/** The payload encoders of the seeded NEWTYPE-over-slice-enum variants
 * (round C4d): the named-form value (minus the root tag) is the enum's
 * discriminated object, written through the slice codec. */
export function payloadEnumEncodersFromTables(
  tables: Readonly<Record<string, string>>,
  codec: SliceCodec,
  depth?: number,
): RootPayloadEncoders {
  const encoders: Record<string, RootPayloadEncoder> = {};
  for (const [wire, type] of Object.entries(tables)) {
    encoders[wire] = (writer: WireWriter, value: Record<string, unknown>) =>
      codec.write(writer, type, value, depth ?? Number.MAX_SAFE_INTEGER);
  }
  return encoders;
}

