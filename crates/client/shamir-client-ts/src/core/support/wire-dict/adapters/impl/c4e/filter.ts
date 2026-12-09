/**
 * The `Filter` adapter (round C4e item 2): the hand-written WireCodec enum of
 * `crates/query/shamir-query-types/src/read/filter/filter_enum.rs` (lines
 * 14-205), pinned by the converted oracle
 * `crates/query/shamir-query-types/src/wire/codec/tests/derive/converted/
 * read_side/filter/filter_tests.rs`: the variant prefix `81 <id>` for all 27
 * declaration-index ids (line 218), the six complete hand-derived wire
 * goldens (lines 249-309), the typed-error contract (lines 327-360) and the
 * exhaustive variant match (lines 374-407).
 *
 * Wire rule (both directions):
 * - the enum site is the EXTERNAL grammar (`readExternalEnum` of
 *   `primitives/reader.ts`, non-plain): there are NO unit variants, so a
 *   bare id is always `invalid-shape` (oracle line 354: `00`), an unknown
 *   unsigned id `invalid-identifier` (line 351), a string or signed
 *   identifier `invalid-identifier` (lines 342, 345-350), a bare string at
 *   the site `invalid-shape` (line 343), and a second map entry
 *   `multiple-entries` (lines 330-335);
 * - the payload is the declaration-index keyed member map of the variant
 *   (`readStructPayload` of `root/payload.ts`): skipped `Option` members
 *   (`fts.limit`, `vector_similarity.ef_search`, `vector_similarity.oversample`,
 *   `computed.expr_args`) are OMITTED when `None` and decode `null`; the
 *   `fts.mode` member resolves its pinned Rust default `default_fts_mode()`
 *   = `"and"` (filter_enum.rs lines 406-408) when absent; unknown member ids
 *   are IGNORED (the type has no `deny_unknown_fields`), a repeated member
 *   is `decode`, a missing required member is `decode`, and a positional
 *   payload array keeps the `positional-struct` class (oracle lines
 *   356-359);
 * - the `FieldPath` members are the canonical string arrays
 *   (`0x91 0xa1 78`); the NUMERIC derive path applies the per-field custom
 *   deserializer (the generated `__WireCodec*Payload` struct copies every
 *   field attribute, `shamir-wire-derive/src/lib.rs` lines 71-76 + 112-114,
 *   and the decode arm binds `map.next_value::<#payload>()`, lines
 *   148-163), so `de_field_path` (filter_enum.rs lines 410-431) accepts a
 *   SINGLE STRING (canonicalized to the one-element array) as well as the
 *   array; serialization always emits the canonical array (the borrowed
 *   payload struct drops only `deserialize_with`, lib.rs lines 90-102); the `ValueCompareOp` member is the `ValueCompareOp`
 *   unit enum of the generated `SLICE_ENUMS` table (bare declaration
 *   index); the `VectorSimilarity.query` member is the `Vec<f32>` float32
 *   array (`0xca` markers, filter_enum.rs line 185) and `oversample` the
 *   `Option<f32>` — the explicitly-typed float32 reads/writes of
 *   `primitives/reader.ts` `readF32` / `primitives/writer.ts` `writeF32`;
 * - `Box<Filter>` (`Not.filter`) is transparent: the member recurses into
 *   this same adapter (oracle golden lines 261-264).
 *
 * Depth: every recursive descent into a `Filter`/`FilterValue` member
 * consumes ONE slice-depth level (`budget - 1`, the generated-graph bound
 * policy of plan category H); the Rust numeric decoder itself recurses per
 * nesting with only the post-decode `check_filter_depth` walk
 * (filter_enum.rs lines 229-247, oracle test lines 410-431), so the TS
 * bound is the stricter input-independent one and the depth-boundary
 * accept/reject pair lives in `wire-dict/__tests__/c4e-filter-controls.test.ts`.
 *
 * Named-form TS value: `{ variant: <wire name>, ...members }` with the
 * snapshot wire names (`eq`, `i_like`, `is_null`, ..., `computed`; the
 * `FieldEq` variant is renamed `field`).
 */

import { WireStrictError } from '../../../primitives/errors.js';
import { MAX_SKIP_DEPTH, type StrictReader, readExternalEnum, type ExternalEnumVariant } from '../../../primitives/reader.js';
import { type WireWriter } from '../../../primitives/writer.js';
import { readStructPayload, writeStructPayload, type SliceCodec } from '../../../root/payload.js';
import { NIL, type RootStructField } from '../../../root/common.js';
import { sliceCodec } from '../../slice-codec.js';
import type { WireDictAdapter } from '../../adapter.js';

/**
 * Filter-local synthetic member type label for the `FieldPath` members: it
 * names NO generated slice type, so only this adapter's wrapper codec owns
 * it (shared exports and module visibility are unchanged).
 */
const FIELD_PATH = 'c4e-filter:FieldPath';

/** One synthetic member row of a variant payload table. */
interface RowSpec {
  readonly index: number;
  readonly wire: string;
  readonly type: string;
  readonly option?: boolean;
  readonly vec?: true;
  readonly dv?: unknown;
  readonly serde?: readonly (readonly [string] | readonly [string, string])[];
}

function row(spec: RowSpec): RootStructField {
  return {
    index: spec.index,
    wire: spec.wire,
    type: spec.type,
    option: spec.option === true,
    ...(spec.vec === true ? { vec: true as const } : {}),
    ...(spec.dv !== undefined ? { dv: spec.dv } : {}),
    serde: spec.serde ?? [],
  };
}

const OPTION_SKIP: readonly (readonly [string, string])[] = [['skip_serializing_if', 'Option::is_none']];

/** True for a fixarray/array16/32 marker byte (local FieldPath probe use). */
function isArrayHeaderMarker(marker: number): boolean {
  return (marker >= 0x90 && marker <= 0x9f) || marker === 0xdc || marker === 0xdd;
}

/** `field: FieldPath` (member of every field-based comparison variant).
 *
 * The Rust `FieldPath` member accepts a single string (`de_field_path`,
 * filter_enum.rs lines 410-431, applied by the numeric derive payload,
 * `shamir-wire-derive/src/lib.rs` lines 71-76) whose canonical re-encode is
 * the string array; the canonical wrong-shape class at the member site is
 * `decode` (converted oracle
 * `converted/read_side/filter/filter_tests.rs:355`), routed through the
 * Filter-local synthetic type label `FIELD_PATH` below (NOT the plain
 * terminal tag `string-array`). */
const FIELD = row({ index: 0, wire: 'field', type: FIELD_PATH });
/** `value: FilterValue`. */
const VALUE = row({ index: 1, wire: 'value', type: 'FilterValue' });
/** `pattern: String`. */
const PATTERN = row({ index: 1, wire: 'pattern', type: 'string' });
/** `values: Vec<FilterValue>`. */
const VALUES = row({ index: 1, wire: 'values', type: 'FilterValue', vec: true });
/** `filters: Vec<Filter>`. */
const FILTERS = row({ index: 0, wire: 'filters', type: 'Filter', vec: true });
/** `filter: Box<Filter>` (transparent). */
const FILTER = row({ index: 0, wire: 'filter', type: 'Filter' });

/** The per-variant payload tables, keyed by the variant wire name. */
const VARIANT_ROWS: Readonly<Record<string, readonly RootStructField[]>> = {
  eq: [FIELD, VALUE],
  ne: [FIELD, VALUE],
  gt: [FIELD, VALUE],
  gte: [FIELD, VALUE],
  lt: [FIELD, VALUE],
  lte: [FIELD, VALUE],
  like: [FIELD, PATTERN],
  i_like: [FIELD, PATTERN],
  regex: [FIELD, PATTERN],
  is_null: [FIELD],
  is_not_null: [FIELD],
  in: [FIELD, VALUES],
  not_in: [FIELD, VALUES],
  contains: [FIELD, VALUE],
  contains_any: [FIELD, VALUES],
  contains_all: [FIELD, VALUES],
  between: [
    FIELD,
    row({ index: 1, wire: 'from', type: 'FilterValue' }),
    row({ index: 2, wire: 'to', type: 'FilterValue' }),
  ],
  exists: [FIELD],
  not_exists: [FIELD],
  and: [FILTERS],
  or: [FILTERS],
  not: [FILTER],
  // The `FieldEq` variant is renamed `field` on the wire (filter_enum.rs
  // line 134) — its PAYLOAD members keep their own declaration names.
  field: [FIELD, VALUE],
  value_compare: [
    row({ index: 0, wire: 'left', type: 'FilterValue' }),
    row({ index: 1, wire: 'cmp', type: 'ValueCompareOp' }),
    row({ index: 2, wire: 'right', type: 'FilterValue' }),
  ],
  fts: [
    FIELD,
    row({ index: 1, wire: 'query', type: 'string' }),
    // `default = "default_fts_mode"` = "and" (filter_enum.rs lines 406-408).
    row({ index: 2, wire: 'mode', type: 'string', dv: 'and' }),
    row({ index: 3, wire: 'limit', type: 'u32', option: true, serde: OPTION_SKIP }),
  ],
  // `vector_similarity` has the Vec<f32>/Option<f32> members — its payload
  // is implemented by the custom read/write pair below, not by rows.
  computed: [
    row({ index: 0, wire: 'expr_op', type: 'string' }),
    row({ index: 1, wire: 'field', type: FIELD_PATH }),
    row({ index: 2, wire: 'expr_args', type: 'FilterValue', option: true, vec: true, serde: OPTION_SKIP }),
    row({ index: 3, wire: 'cmp', type: 'string' }),
    row({ index: 4, wire: 'value', type: 'FilterValue' }),
  ],
};

/**
 * The typed `FieldPath` member read. The numeric derive path applies
 * `de_field_path` (filter_enum.rs lines 410-431: the untagged
 * `StringOrSeq` accepts a single string OR a string array), so a single
 * string decodes as the one-element path and the canonical write side
 * (`writeFieldPath`) re-emits the array form. Any other shape is `decode`
 * (the converted oracle's wrong-shape class at the member site,
 * `converted/read_side/filter/filter_tests.rs:355`).
 */
function readFieldPath(reader: StrictReader, what: string): string[] {
  const marker = reader.peekByte();
  if (marker !== undefined && marker !== NIL && !isArrayHeaderMarker(marker)) {
    // `de_field_path` untagged `One(String)`: a single string is the
    // one-element path (canonical re-encode: the string array).
    return [reader.readStr()];
  }
  let count: number;
  try {
    count = reader.readArrayHeader();
  } catch (error) {
    if (error instanceof WireStrictError && error.kind === 'invalid-shape') {
      throw new WireStrictError('decode', `${what}: FieldPath must be a string or an array of strings`);
    }
    throw error;
  }
  const items: string[] = [];
  for (let i = 0; i < count; i += 1) {
    items.push(reader.readStr());
  }
  return items;
}

/** Write the `FieldPath` member as its canonical string array (strict). */
function writeFieldPath(writer: WireWriter, raw: unknown): void {
  if (!Array.isArray(raw) || raw.some((item) => typeof item !== 'string')) {
    throw new TypeError('Filter FieldPath member requires an array of strings');
  }
  writer.writeArrayHeader(raw.length);
  for (const item of raw) {
    writer.writeStr(item);
  }
}

/**
 * The Filter payload codec: delegates every non-synthetic type to the
 * published slice codec and reads/writes only the synthetic `FIELD_PATH`
 * label itself. Payload helpers still pass exactly one nesting level on the
 * ordinary nested slice types (`Filter`, `FilterValue`) because the `depth`
 * argument is forwarded untouched to the base codec.
 */
function filterCodec(): SliceCodec {
  const base = sliceCodec();
  return {
    owns: (type: string) => type === FIELD_PATH || base.owns(type),
    read: (reader: StrictReader, type: string, depth: number) =>
      type === FIELD_PATH ? readFieldPath(reader, 'Filter FieldPath') : base.read(reader, type, depth),
    write: (writer: WireWriter, type: string, value: unknown, depth: number) => {
      if (type === FIELD_PATH) {
        writeFieldPath(writer, value);
        return;
      }
      base.write(writer, type, value, depth);
    },
  };
}

/** The declaration-order wire names of the 27 `Filter` variants. */
const VARIANT_NAMES: readonly string[] = [
  'eq', 'ne', 'gt', 'gte', 'lt', 'lte',
  'like', 'i_like', 'regex',
  'is_null', 'is_not_null',
  'in', 'not_in', 'contains', 'contains_any', 'contains_all',
  'between', 'exists', 'not_exists',
  'and', 'or', 'not', 'field', 'value_compare', 'fts', 'vector_similarity', 'computed',
];

/** A u32 member read with the `decode` range class (`limit`, `ef_search`). */
function readU32(reader: StrictReader, what: string): number {
  const value = reader.readU64();
  if (value > 0xffff_ffffn) {
    throw new WireStrictError('decode', `Filter.${what}: value ${value} out of range for u32`);
  }
  return Number(value);
}

/** `Option<u32>`: nil decodes `null`, an integer decodes itself, else `decode`. */
function readOptionU32(reader: StrictReader, what: string): number | null {
  if (reader.peekByte() === NIL) {
    reader.readNil();
    return null;
  }
  return readU32(reader, what);
}

/** `Option<f32>`: nil decodes `null`, a float32 decodes itself, else `decode`. */
function readOptionF32(reader: StrictReader): number | null {
  if (reader.peekByte() === NIL) {
    reader.readNil();
    return null;
  }
  return reader.readF32();
}

/**
 * The `VectorSimilarity` payload (`filter_enum.rs` lines 182-191): members
 * `field` (0, string array), `query` (1, `Vec<f32>`), `k` (2, u32),
 * `ef_search` (3, `Option<u32>`) and `oversample` (4, `Option<f32>`); the
 * two options are omitted when `None`; unknown ids are ignored, a repeated
 * member is `decode`, a missing required member is `decode`, and a
 * positional array at the site keeps `positional-struct`.
 */
function readVectorSimilarity(reader: StrictReader): Record<string, unknown> {
  let count: number;
  try {
    count = reader.readStructHeader();
  } catch (error) {
    // Rust parity: a scalar where the keyed payload struct is expected is
    // `decode`; the positional-array case keeps its own class.
    if (error instanceof WireStrictError && error.kind === 'invalid-shape') {
      throw new WireStrictError('decode', 'Filter.vector_similarity: wire struct must be a keyed map, not a scalar');
    }
    throw error;
  }
  const seen = new Map<number, unknown>();
  const requireNew = (id: number, what: string): void => {
    if (seen.has(id)) {
      throw new WireStrictError('decode', `Filter.vector_similarity repeats member ${what}`);
    }
  };
  for (let i = 0; i < count; i += 1) {
    // Member ids are the derived unsigned ids (`readIdentifier` maps a
    // string/signed key to `invalid-identifier`, exactly like the tables).
    const rawKey = reader.readIdentifier('Filter.vector_similarity');
    const key = typeof rawKey === 'bigint' ? -1 : rawKey;
    switch (key) {
      case 0: {
        requireNew(0, 'field');
        seen.set(0, readFieldPath(reader, 'Filter.vector_similarity field'));
        break;
      }
      case 1: {
        requireNew(1, 'query');
        const elementCount = reader.readArrayHeader();
        const items: number[] = [];
        for (let e = 0; e < elementCount; e += 1) {
          items.push(reader.readF32());
        }
        seen.set(1, items);
        break;
      }
      case 2:
        requireNew(2, 'k');
        seen.set(2, readU32(reader, 'k'));
        break;
      case 3:
        requireNew(3, 'ef_search');
        seen.set(3, readOptionU32(reader, 'ef_search'));
        break;
      case 4:
        requireNew(4, 'oversample');
        seen.set(4, readOptionF32(reader));
        break;
      default:
        // Unknown member id under a permissive struct: value fully parsed.
        reader.skipValue(MAX_SKIP_DEPTH, 'Filter.vector_similarity');
    }
  }
  for (const id of [0, 1, 2]) {
    if (!seen.has(id)) {
      throw new WireStrictError('decode', `Filter.vector_similarity is missing required member id ${id}`);
    }
  }
  return {
    field: seen.get(0),
    query: seen.get(1),
    k: seen.get(2),
    ef_search: seen.has(3) ? seen.get(3) : null,
    oversample: seen.has(4) ? seen.get(4) : null,
  };
}

/**
 * Validate a u32 write-side value given as `number` or `bigint` (the Rust
 * fields `k` and `ef_search` are `u32`, filter_enum.rs lines 185-188).
 * Type errors use the write-side `TypeError` convention; range errors mirror
 * the primitives/writer `validateInteger` messages, restricted to [0, u32::MAX]
 * (bigint keeps the full unsigned-32 range support, numbers must be finite
 * exact integers within the safe range like every other `writeUnsigned` call
 * site).
 */
function requireU32(label: string, value: number | bigint): void {
  const min = 0n;
  const max = 0xffff_ffffn;
  if (typeof value === 'number') {
    if (!Number.isFinite(value)) {
      throw new RangeError(`Filter vector_similarity "${label}" must be a finite integer, got ${value}`);
    }
    if (!Number.isInteger(value)) {
      throw new RangeError(`Filter vector_similarity "${label}" must be an integer, got ${value}`);
    }
    if (value > Number.MAX_SAFE_INTEGER || value < Number.MIN_SAFE_INTEGER) {
      throw new RangeError(`Filter vector_similarity "${label}" beyond the safe-integer range must be passed as bigint, got ${value}`);
    }
    const asBigint = BigInt(value);
    if (asBigint < min || asBigint > max) {
      throw new RangeError(`Filter vector_similarity "${label}" out of range [${min}, ${max}]: ${value}`);
    }
    return;
  }
  if (value < min || value > max) {
    throw new RangeError(`Filter vector_similarity "${label}" out of range [${min}, ${max}]: ${value}`);
  }
}

/** Write the `VectorSimilarity` named form (options omitted when `null`). */
function writeVectorSimilarity(writer: WireWriter, value: Record<string, unknown>): void {
  for (const key of Object.keys(value)) {
    if (key !== 'variant' && key !== 'field' && key !== 'query' && key !== 'k' && key !== 'ef_search' && key !== 'oversample') {
      throw new WireStrictError('invalid-shape', `named-form value has undeclared struct field "${key}"`);
    }
  }
  const field = value['field'];
  const query = value['query'];
  const k = value['k'];
  if (!Array.isArray(field) || field.some((item) => typeof item !== 'string')) {
    throw new TypeError('Filter vector_similarity requires a string-array "field"');
  }
  if (!Array.isArray(query) || query.some((item) => typeof item !== 'number')) {
    throw new TypeError('Filter vector_similarity requires a number-array "query" (float32 values)');
  }
  if (typeof k !== 'number' && typeof k !== 'bigint') {
    throw new TypeError('Filter vector_similarity requires the member "k"');
  }
  requireU32('k', k);
  const efSearch = value['ef_search'] ?? null;
  const oversample = value['oversample'] ?? null;
  const entries = 3 + (efSearch !== null ? 1 : 0) + (oversample !== null ? 1 : 0);
  writer.writeMapHeader(entries);
  writer.writeUnsigned(0);
  writer.writeArrayHeader(field.length);
  for (const item of field) {
    writer.writeStr(item);
  }
  writer.writeUnsigned(1);
  writer.writeArrayHeader(query.length);
  for (const item of query) {
    writer.writeF32(item);
  }
  writer.writeUnsigned(2);
  writer.writeUnsigned(k);
  if (efSearch !== null) {
    if (typeof efSearch !== 'number' && typeof efSearch !== 'bigint') {
      throw new TypeError('Filter vector_similarity "ef_search" must be a number or null');
    }
    requireU32('ef_search', efSearch);
    writer.writeUnsigned(3);
    writer.writeUnsigned(efSearch);
  }
  if (oversample !== null) {
    if (typeof oversample !== 'number') {
      throw new TypeError('Filter vector_similarity "oversample" must be a number or null');
    }
    writer.writeUnsigned(4);
    writer.writeF32(oversample);
  }
}

export const FILTER_ADAPTER: WireDictAdapter = {
  typeName: 'Filter',

  read(reader, budget) {
    if (budget <= 0) {
      throw new WireStrictError('decode', 'Filter: nested slice depth budget exceeded');
    }
    const codec = filterCodec();
    const variants: ExternalEnumVariant<Record<string, unknown>>[] = VARIANT_NAMES.map((wire, id) => ({
      id,
      unit: false as const,
      readPayload: (payloadReader: StrictReader): Record<string, unknown> => {
        if (wire === 'vector_similarity') {
          return { ...readVectorSimilarity(payloadReader) };
        }
        const rows = VARIANT_ROWS[wire];
        if (rows === undefined) {
          throw new WireStrictError('decode', `Filter variant "${wire}" has no payload table`);
        }
        // The declaration-index keyed member map; nested members recurse at
        // `budget - 1` (one generated-graph level per adapter frame).
        return readStructPayload(payloadReader, rows, codec, budget - 1, false, `Filter.${wire}`);
      },
    }));
    const decoded = readExternalEnum(reader, variants, 'Filter');
    const wire = VARIANT_NAMES[decoded.id];
    if (wire === undefined) {
      throw new WireStrictError('decode', `Filter variant id ${decoded.id} outside the declaration order`);
    }
    return { variant: wire, ...(decoded.value ?? {}) };
  },

  write(writer, value, budget) {
    if (budget <= 0) {
      throw new WireStrictError('decode', 'Filter: nested slice depth budget exceeded');
    }
    if (typeof value !== 'object' || value === null || Array.isArray(value)) {
      throw new TypeError('Filter requires a discriminated object with a string "variant"');
    }
    const record = value as Record<string, unknown>;
    const variant = record['variant'];
    if (typeof variant !== 'string') {
      throw new TypeError('Filter requires a discriminated object with a string "variant"');
    }
    const id = VARIANT_NAMES.indexOf(variant);
    if (id < 0) {
      throw new TypeError(`Filter requires a known "variant" discriminator, got ${variant}`);
    }
    const codec = filterCodec();
    const payload: Record<string, unknown> = { ...record };
    delete payload['variant'];
    writer.writeMapHeader(1);
    writer.writeUnsigned(id);
    if (variant === 'vector_similarity') {
      writeVectorSimilarity(writer, payload);
      return;
    }
    const rows = VARIANT_ROWS[variant];
    if (rows === undefined) {
      throw new TypeError(`Filter variant "${variant}" has no payload table`);
    }
    writeStructPayload(writer, rows, payload, codec, budget - 1);
  },
};
