/**
 * The `FilterValue` adapter (round C4e item 2): the mode-aware hand-written
 * serde of `crates/query/shamir-query-types/src/read/filter_value.rs` (the
 * `wire` module lines 141-208 and `read/filter_value_decoder.rs` lines
 * 144-497), pinned by the converted oracle
 * `crates/query/shamir-query-types/src/wire/codec/tests/derive/converted/
 * read_side/filter/filter_value_tests.rs` (exact golden literals for all 13
 * FIXED ids at lines 6-40, asserted at 103-123; the `Binary` bin rule at
 * lines 125-133: a bin payload is the accepted form and a msgpack ARRAY of
 * integers at id 4 is the `decode` class) and the shared typed-error
 * contract (lines 135-139).
 *
 * Wire rule (both directions):
 * - the enum site is the EXTERNAL grammar (`readExternalEnum` of
 *   `primitives/reader.ts`, non-plain): the unit variant `Null` is the bare
 *   id `00` and also `{0: nil}` (decoder line 414-419); a BARE id `1..=12`
 *   of a payload variant is `invalid-shape` (`WireVisitor::unit`, decoder
 *   lines 351-359) and a bare id `> 12` is `invalid-identifier`;
 * - ids 1-12 carry the one-entry map `{id: payload}`; a second entry is
 *   `multiple-entries` (decoder lines 453-455);
 * - id 4 `Binary` is the serde_bytes BIN form (`BinaryBytes`, decoder lines
 *   319-346): any bin marker is accepted, an array of integers is `decode`
 *   (oracle line 131);
 * - ids 7-12 wrap their member in the permissive `Single<T>` indexed map
 *   (decoder lines 223-262): member id 0 is the value, UNKNOWN ids are
 *   ignored (their values still fully parsed), a REPEATED id 0 is the
 *   `decode` class (`duplicate_field`) and a MISSING id 0 too
 *   (`missing_field`); a positional array at that site is `positional-struct`
 *   (`visit_seq`, decoder lines 252-254);
 * - id 8 `QueryRef` payload is the two-member map `QueryRefFields`
 *   (decoder lines 264-317): id 0 the `alias` string (required), id 1 the
 *   `Option<String>` path (nil → `None`, absent → `None`);
 * - id 2 `Int` is i64 (an unsigned payload beyond i64::MAX is `decode`) and
 *   decodes with the generic number-or-bigint semantics
 *   (`root/common.ts` `normalizeInt`: safe integers narrow to `number`,
 *   larger magnitudes stay `bigint`; the writer accepts both),
 *   id 3 `Float` the float64 marker;
 * - the recursion companions `FnCall` (id 9 member), `FilterExpr` (id 10
 *   member) and `Cond` (id 11 member, `Box` transparent) are implemented
 *   here with their own exact rules (see `readFnCall`/`readFilterExpr`/
 *   `readCond`); every recursive descent consumes ONE slice-depth level
 *   (`budget - 1`), the generated-graph bound policy of the plan's
 *   category H.
 *
 * Named-form TS value (discriminated object, the same shape the slice
 * codec's externally tagged enums use):
 * `{ variant: 'Null' }`, `{ variant: 'Bool', value }`,
 * `{ variant: 'Int', value }`, `{ variant: 'Float', value }`,
 * `{ variant: 'Binary', value: Uint8Array }`,
 * `{ variant: 'String', value }`, `{ variant: 'Array', value: FV[] }`,
 * `{ variant: 'FieldRef', path: string[] }`,
 * `{ variant: 'QueryRef', alias, path: string | null }`,
 * `{ variant: 'FnCall', call: FnCallNamed }`,
 * `{ variant: 'Expr', expr: { op, args } }`,
 * `{ variant: 'Cond', cond: { if, then, else } }`,
 * `{ variant: 'Param', name }` — where `FnCallNamed` is the bare function
 * name string (`Simple`) or `{ variant: 'Complex', name, args }`.
 */

import { WireStrictError } from '../../../primitives/errors.js';
import { MAX_SKIP_DEPTH, type StrictReader, readExternalEnum, type ExternalEnumVariant } from '../../../primitives/reader.js';
import { type WireWriter } from '../../../primitives/writer.js';
import { normalizeInt } from '../../../root/common.js';
import { sliceCodec } from '../../slice-codec.js';
import type { WireDictAdapter } from '../../adapter.js';

/** The i64 bounds of the `Int` payload (an out-of-range unsigned is `decode`). */
const I64_MIN = -0x8000_0000_0000_0000n;
const I64_MAX = 0x7fff_ffff_ffff_ffffn;

type FnCallNamed = string | Record<string, unknown>;

function decodeError(message: string): never {
  throw new WireStrictError('decode', message);
}

function shapeError(message: string): never {
  throw new WireStrictError('invalid-shape', message);
}

function identifierError(message: string): never {
  throw new WireStrictError('invalid-identifier', message);
}

function positionalStruct(): never {
  throw new WireStrictError('positional-struct', 'wire structs must use maps, not positional arrays');
}

/** A scalar where the keyed payload struct is expected is `decode` (payload.ts parity). */
function readStructHeaderOrDecode(reader: StrictReader, what: string): number {
  try {
    return reader.readStructHeader();
  } catch (error) {
    if (error instanceof WireStrictError && error.kind === 'invalid-shape') {
      throw new WireStrictError('decode', `${what}: wire struct must be a keyed map, not a scalar`);
    }
    throw error;
  }
}

/**
 * A scalar where the keyed payload struct is expected is `decode`
 * (`WireVisitor` forwards `deserialize_struct` on a scalar to `visit_...`
 * invalid-shape, which serde maps to the `decode` class — payload.ts parity).
 * The positional-array class is preserved by the callers' earlier explicit
 * array checks; this helper only rewrites the scalar/map-header case.
 */
function readMapHeaderOrDecode(reader: StrictReader, what: string): number {
  try {
    return reader.readMapHeader();
  } catch (error) {
    if (error instanceof WireStrictError && error.kind === 'invalid-shape') {
      throw new WireStrictError('decode', `${what}: wire struct must be a keyed map, not a scalar`);
    }
    throw error;
  }
}

/** True for a fixarray/array16/32 marker byte. */
function isArrayMarker(marker: number): boolean {
  return (marker >= 0x90 && marker <= 0x9f) || marker === 0xdc || marker === 0xdd;
}

/** True for a fixmap/map16/32 marker byte. */
function isMapMarker(marker: number): boolean {
  return (marker >= 0x80 && marker <= 0x8f) || marker === 0xde || marker === 0xdf;
}

/**
 * One `Single<T>` payload map (decoder lines 223-262): member id 0 is read
 * with `readMember`, unknown ids are skipped (fully parsed, `IgnoredAny`),
 * a repeated id 0 and a missing id 0 are `decode`, a positional array at
 * the site is `positional-struct`, a scalar is `decode`.
 */
function readSingleMap(reader: StrictReader, what: string, readMember: () => unknown): unknown {
  const marker = reader.peekByte();
  if (marker === undefined) {
    decodeError('FilterValue: MessagePack input ended early');
  }
  if (isArrayMarker(marker)) {
    reader.readArrayHeader();
    positionalStruct();
  }
  if (!isMapMarker(marker)) {
    // A scalar where the payload map is expected: fully parsed, then `decode`.
    reader.skipValue(MAX_SKIP_DEPTH, what);
    decodeError('FilterValue payload must be an indexed map');
  }
  const count = reader.readMapHeader();
  let value: unknown;
  let seen = false;
  for (let i = 0; i < count; i += 1) {
    const key = reader.readIdentifier(what);
    if (typeof key === 'bigint' || key < 0) {
      identifierError('FilterValue payload keys must be unsigned member ids');
    }
    if (key === 0) {
      if (seen) {
        decodeError('FilterValue payload repeats member id 0');
      }
      seen = true;
      value = readMember();
    } else {
      // Unknown member id: the value is still fully parsed (`IgnoredAny`).
      reader.skipValue(MAX_SKIP_DEPTH, what);
    }
  }
  if (!seen) {
    decodeError('FilterValue payload is missing member id 0');
  }
  return value;
}

/**
 * One `Vec<String>` FieldPath payload: an array of strings, else `decode`.
 * NOTE (round C4e correction): unlike the `Filter` members (whose numeric
 * derive payload applies `de_field_path`), the `FieldRef` member is the
 * hand-written `Single<FieldPath>` dispatch (`filter_value_decoder.rs`
 * lines 431-432: `map.next_value::<Single<FieldPath>>()`), where
 * `FieldPath = Vec<String>` is the PLAIN derive — a single string is
 * `Decode` here, exactly like this reader's array-header-only rule.
 */
function readFieldPath(reader: StrictReader, what: string): string[] {
  const count = reader.readArrayHeader();
  const items: string[] = [];
  for (let i = 0; i < count; i += 1) {
    items.push(reader.readStr());
  }
  return items;
}

/** `Option<String>`: nil decodes `null`, a string decodes itself, else `decode`. */
function readOptionString(reader: StrictReader): string | null {
  const marker = reader.peekByte();
  if (marker === 0xc0) {
    reader.readNil();
    return null;
  }
  return reader.readStr();
}

/** The `FnCall` grammar (fn_call_tests.rs lines 24-27, 40-66): id-dispatched. */
export function readFnCall(reader: StrictReader, budget: number, what: string): FnCallNamed {
  const variants: ExternalEnumVariant<unknown>[] = [
    {
      id: 0,
      unit: false,
      readPayload: (payloadReader) => payloadReader.readStr(),
    },
    {
      id: 1,
      unit: false,
      readPayload: (payloadReader) => {
        // `Complex { name, args }`: name id 0 required, args id 1 default
        // `[]` + `skip_serializing_if = Vec::is_empty` (fn_call.rs lines
        // 29-33); unknown ids ignored, duplicates `decode`.
        const marker = payloadReader.peekByte();
        if (marker !== undefined && isArrayMarker(marker)) {
          payloadReader.readArrayHeader();
          positionalStruct();
        }
        const count = readMapHeaderOrDecode(payloadReader, 'FnCall.Complex');
        let name: string | undefined;
        let args: unknown[] | undefined;
        for (let i = 0; i < count; i += 1) {
          const key = payloadReader.readIdentifier(what);
          if (typeof key === 'bigint' || key < 0) {
            identifierError('FnCall payload keys must be unsigned member ids');
          }
          if (key === 0) {
            if (name !== undefined) decodeError('FnCall payload repeats member id 0');
            name = payloadReader.readStr();
          } else if (key === 1) {
            if (args !== undefined) decodeError('FnCall payload repeats member id 1');
            const elementCount = payloadReader.readArrayHeader();
            args = [];
            for (let e = 0; e < elementCount; e += 1) {
              args.push(readFilterValueInto(payloadReader, budget - 1));
            }
          } else {
            payloadReader.skipValue(MAX_SKIP_DEPTH, what);
          }
        }
        if (name === undefined) {
          decodeError('FnCall payload is missing member id 0 (name)');
        }
        return { variant: 'Complex', name, args: args ?? [] };
      },
    },
  ];
  const decoded = readExternalEnum(reader, variants, what);
  const payload = decoded.value;
  return typeof payload === 'string' ? payload : (payload as Record<string, unknown>);
}

/** The `FilterExpr` grammar (`82 00 <op id> 01 <args array>`, oracle line 65). */
export function readFilterExpr(reader: StrictReader, budget: number, what: string): Record<string, unknown> {
  const codec = sliceCodec();
  const count = readStructHeaderOrDecode(reader, what);
  let op: unknown;
  let args: unknown;
  let seenOp = false;
  let seenArgs = false;
  for (let i = 0; i < count; i += 1) {
    const key = reader.readIdentifier(what);
    if (typeof key === 'bigint' || key < 0) {
      identifierError('FilterExpr keys must be unsigned member ids');
    }
    if (key === 0) {
      if (seenOp) decodeError('FilterExpr repeats member id 0');
      seenOp = true;
      // The `FilterExprOp` unit enum: the bare declaration index.
      op = codec.read(reader, 'FilterExprOp', budget - 1);
    } else if (key === 1) {
      if (seenArgs) decodeError('FilterExpr repeats member id 1');
      seenArgs = true;
      const elementCount = reader.readArrayHeader();
      const items: unknown[] = [];
      for (let e = 0; e < elementCount; e += 1) {
        items.push(readFilterValueInto(reader, budget - 1));
      }
      args = items;
    } else {
      reader.skipValue(MAX_SKIP_DEPTH, what);
    }
  }
  if (!seenOp || !seenArgs) {
    decodeError('FilterExpr is missing a required member');
  }
  return { op, args };
}

/** The `Cond` grammar (`83 00 <Filter> 01 <then> 02 <else>`, oracle line 84). */
export function readCond(reader: StrictReader, budget: number, what: string): Record<string, unknown> {
  const codec = sliceCodec();
  const count = readStructHeaderOrDecode(reader, what);
  const members = new Map<number, unknown>();
  for (let i = 0; i < count; i += 1) {
    const key = reader.readIdentifier(what);
    if (typeof key === 'bigint' || key < 0) {
      identifierError('Cond keys must be unsigned member ids');
    }
    if (members.has(key)) {
      decodeError(`Cond repeats member id ${key}`);
    }
    const codecType = key === 0 ? 'Filter' : 'FilterValue';
    if (key === 0 || key === 1 || key === 2) {
      members.set(key, codec.read(reader, codecType, budget - 1));
    } else {
      // Unknown member id under a PERMISSIVE derived struct: the value is
      // still fully parsed (`IgnoredAny`) and the decode succeeds.
      reader.skipValue(MAX_SKIP_DEPTH, what);
    }
  }
  for (const id of [0, 1, 2]) {
    if (!members.has(id)) {
      decodeError(`Cond is missing member id ${id}`);
    }
  }
  return { if: members.get(0), then: members.get(1), else: members.get(2) };
}

/** Decode one `FilterValue` frame from `reader` (the recursion entry). */
export function readFilterValueInto(reader: StrictReader, budget: number): unknown {
  return FILTER_VALUE_ADAPTER.read(reader, budget);
}

/**
 * The variant callback table of one decode invocation: a FACTORY over the
 * per-call `budget` so every recursion edge captures the budget of ITS OWN
 * invocation (a module-level table with a shared mutable budget would let a
 * nested frame overwrite the sibling frames' budget).
 */
function filterValueVariants(budget: number): readonly ExternalEnumVariant<unknown>[] {
  return [
    { id: 0, unit: true },
    { id: 1, unit: false, readPayload: (r) => ({ value: r.readBool() }) },
    {
      id: 2,
      unit: false,
      readPayload: (r) => {
        const value = r.readI64();
        if (value < I64_MIN || value > I64_MAX) {
          decodeError('FilterValue Int payload out of range for i64');
        }
        // The generic decoder's number-or-bigint semantics (`root/common.ts`
        // `normalizeInt`): a safe integer narrows to `number`, anything
        // beyond `Number.MAX_SAFE_INTEGER` stays a `bigint`.
        return { value: normalizeInt(value) };
      },
    },
    { id: 3, unit: false, readPayload: (r) => ({ value: r.readF64() }) },
    { id: 4, unit: false, readPayload: (r) => ({ value: r.readBin() }) },
    { id: 5, unit: false, readPayload: (r) => ({ value: r.readStr() }) },
    {
      id: 6,
      unit: false,
      readPayload: (r) => {
        const count = r.readArrayHeader();
        const items: unknown[] = [];
        for (let i = 0; i < count; i += 1) {
          items.push(readFilterValueInto(r, budget - 1));
        }
        return { value: items };
      },
    },
    {
      id: 7,
      unit: false,
      readPayload: (r) => ({ path: readSingleMap(r, 'FilterValue.FieldRef', () => readFieldPath(r, 'FilterValue.FieldRef')) }),
    },
    {
      id: 8,
      unit: false,
      readPayload: (r) => {
        // `QueryRefFields` (decoder lines 264-317): alias id 0 required,
        // path id 1 `Option<String>`, unknown ids ignored.
        const marker = r.peekByte();
        if (marker !== undefined && isArrayMarker(marker)) {
          r.readArrayHeader();
          shapeError('QueryRef payload must be an indexed map, not a positional array');
        }
        const count = readMapHeaderOrDecode(r, 'FilterValue.QueryRef');
        let alias: string | undefined;
        let path: string | null | undefined;
        for (let i = 0; i < count; i += 1) {
          const key = r.readIdentifier('FilterValue.QueryRef');
          if (typeof key === 'bigint' || key < 0) {
            identifierError('QueryRef payload keys must be unsigned member ids');
          }
          if (key === 0) {
            if (alias !== undefined) decodeError('QueryRef payload repeats member id 0');
            alias = r.readStr();
          } else if (key === 1) {
            if (path !== undefined) decodeError('QueryRef payload repeats member id 1');
            path = readOptionString(r);
          } else {
            r.skipValue(MAX_SKIP_DEPTH, 'FilterValue.QueryRef');
          }
        }
        if (alias === undefined) {
          decodeError('QueryRef payload is missing member id 0 (alias)');
        }
        return { alias, path: path ?? null };
      },
    },
    {
      id: 9,
      unit: false,
      readPayload: (r) => ({ call: readSingleMap(r, 'FilterValue.FnCall', () => readFnCall(r, budget - 1, 'FilterValue.FnCall')) }),
    },
    {
      id: 10,
      unit: false,
      readPayload: (r) => ({ expr: readSingleMap(r, 'FilterValue.Expr', () => readFilterExpr(r, budget - 1, 'FilterValue.Expr')) }),
    },
    {
      id: 11,
      unit: false,
      readPayload: (r) => ({ cond: readSingleMap(r, 'FilterValue.Cond', () => readCond(r, budget - 1, 'FilterValue.Cond')) }),
    },
    {
      id: 12,
      unit: false,
      readPayload: (r) => ({ name: readSingleMap(r, 'FilterValue.Param', () => r.readStr()) }),
    },
  ];
}

// ── write side ───────────────────────────────────────────────────────────────

function writePayloadFrame(writer: WireWriter, id: number, writePayload: () => void): void {
  writer.writeMapHeader(1);
  writer.writeUnsigned(id);
  writePayload();
}

function requireObject(value: unknown): Record<string, unknown> {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) {
    throw new TypeError('FilterValue requires a discriminated object with a string "variant"');
  }
  const record = value as Record<string, unknown>;
  if (typeof record['variant'] !== 'string') {
    throw new TypeError('FilterValue requires a discriminated object with a string "variant"');
  }
  return record;
}

function requireMember(record: Record<string, unknown>, key: string): unknown {
  const raw = record[key];
  if (raw === undefined) {
    throw new TypeError(`FilterValue variant requires the member "${key}"`);
  }
  return raw;
}

/** Write the `FnCall` named form (bare string or the Complex object). */
export function writeFnCall(writer: WireWriter, value: unknown, budget: number): void {
  const codec = sliceCodec();
  if (typeof value === 'string') {
    // `FnCall::Simple` = `81 00 <str>` (fn_call_tests.rs line 24).
    writePayloadFrame(writer, 0, () => writer.writeStr(value));
    return;
  }
  if (typeof value !== 'object' || value === null) {
    throw new TypeError('FnCall requires a function-name string or a Complex object');
  }
  const record = value as Record<string, unknown>;
  if (record['variant'] !== 'Complex') {
    throw new TypeError('FnCall object value must be the Complex form');
  }
  const name = requireMember(record, 'name');
  if (typeof name !== 'string') {
    throw new TypeError('FnCall Complex requires the string member "name"');
  }
  // Rust `Vec<FilterValue>` only defaults when the member is absent; an
  // explicit `null` (or any non-array) is a type error, not an empty vec.
  const args = record['args'] === undefined ? [] : record['args'];
  if (!Array.isArray(args)) {
    // Fail closed: a non-array `args` must NOT be silently treated as the
    // skipped empty form (`fn_call.rs` lines 29-33 only skip an EMPTY vec).
    throw new TypeError('FnCall Complex requires the array member "args"');
  }
  writePayloadFrame(writer, 1, () => {
    if (args.length > 0) {
      writer.writeMapHeader(2);
      writer.writeUnsigned(0);
      writer.writeStr(name);
      writer.writeUnsigned(1);
      writer.writeArrayHeader(args.length);
      for (const item of args) {
        codec.write(writer, 'FilterValue', item, budget - 1);
      }
    } else {
      // `args` is skipped when empty (fn_call_tests.rs lines 25-27).
      writer.writeMapHeader(1);
      writer.writeUnsigned(0);
      writer.writeStr(name);
    }
  });
}

/** Write the BARE `FilterExpr` struct map `{ op, args }` (args always written). */
export function writeFilterExpr(writer: WireWriter, value: unknown, budget: number): void {
  const codec = sliceCodec();
  if (typeof value !== 'object' || value === null) {
    throw new TypeError('FilterExpr requires an object with "op" and "args"');
  }
  const record = value as Record<string, unknown>;
  const op = requireMember(record, 'op');
  if (typeof op !== 'string') {
    throw new TypeError('FilterExpr requires the string member "op"');
  }
  const args = requireMember(record, 'args');
  if (!Array.isArray(args)) {
    throw new TypeError('FilterExpr requires the array member "args"');
  }
  writer.writeMapHeader(2);
  writer.writeUnsigned(0);
  codec.write(writer, 'FilterExprOp', op, budget - 1);
  writer.writeUnsigned(1);
  writer.writeArrayHeader(args.length);
  for (const item of args) {
    codec.write(writer, 'FilterValue', item, budget - 1);
  }
}

/** Write the BARE `Cond` struct map `{ if, then, else }`. */
export function writeCond(writer: WireWriter, value: unknown, budget: number): void {
  const codec = sliceCodec();
  if (typeof value !== 'object' || value === null) {
    throw new TypeError('Cond requires an object with "if", "then" and "else"');
  }
  const record = value as Record<string, unknown>;
  const condition = requireMember(record, 'if');
  const thenValue = requireMember(record, 'then');
  const elseValue = requireMember(record, 'else');
  writer.writeMapHeader(3);
  writer.writeUnsigned(0);
  codec.write(writer, 'Filter', condition, budget - 1);
  writer.writeUnsigned(1);
  codec.write(writer, 'FilterValue', thenValue, budget - 1);
  writer.writeUnsigned(2);
  codec.write(writer, 'FilterValue', elseValue, budget - 1);
}

export const FILTER_VALUE_ADAPTER: WireDictAdapter = {
  typeName: 'FilterValue',

  read(reader, budget) {
    if (budget <= 0) {
      throw new WireStrictError('decode', 'FilterValue: nested slice depth budget exceeded');
    }
    const decoded = readExternalEnum(reader, filterValueVariants(budget), 'FilterValue');
    if (decoded.id === 0) {
      return { variant: 'Null' };
    }
    const payload = (decoded.value ?? {}) as Record<string, unknown>;
    const variantNames = [
      'Bool', 'Int', 'Float', 'Binary', 'String', 'Array',
      'FieldRef', 'QueryRef', 'FnCall', 'Expr', 'Cond', 'Param',
    ];
    const variant = variantNames[decoded.id - 1];
    return { variant, ...payload };
  },

  write(writer, value, budget) {
    if (budget <= 0) {
      throw new WireStrictError('decode', 'FilterValue: nested slice depth budget exceeded');
    }
    const record = requireObject(value);
    const variant = record['variant'];
    const codec = sliceCodec();
    switch (variant) {
      case 'Null':
        if (Object.keys(record).length !== 1) {
          throw new TypeError('FilterValue Null carries no members');
        }
        writer.writeUnsigned(0);
        return;
      case 'Bool': {
        const raw = requireMember(record, 'value');
        if (typeof raw !== 'boolean') throw new TypeError('FilterValue Bool requires a boolean "value"');
        writePayloadFrame(writer, 1, () => writer.writeBool(raw));
        return;
      }
      case 'Int': {
        const raw = requireMember(record, 'value');
        if (typeof raw !== 'number' && typeof raw !== 'bigint') {
          throw new TypeError('FilterValue Int requires a number or bigint "value"');
        }
        writePayloadFrame(writer, 2, () => writer.writeSigned(raw));
        return;
      }
      case 'Float': {
        const raw = requireMember(record, 'value');
        if (typeof raw !== 'number') throw new TypeError('FilterValue Float requires a number "value"');
        writePayloadFrame(writer, 3, () => writer.writeF64(raw));
        return;
      }
      case 'Binary': {
        const raw = requireMember(record, 'value');
        if (!(raw instanceof Uint8Array)) throw new TypeError('FilterValue Binary requires a Uint8Array "value"');
        writePayloadFrame(writer, 4, () => writer.writeBin(raw));
        return;
      }
      case 'String': {
        const raw = requireMember(record, 'value');
        if (typeof raw !== 'string') throw new TypeError('FilterValue String requires a string "value"');
        writePayloadFrame(writer, 5, () => writer.writeStr(raw));
        return;
      }
      case 'Array': {
        const raw = requireMember(record, 'value');
        if (!Array.isArray(raw)) throw new TypeError('FilterValue Array requires an array "value"');
        writePayloadFrame(writer, 6, () => {
          writer.writeArrayHeader(raw.length);
          for (const item of raw) {
            codec.write(writer, 'FilterValue', item, budget - 1);
          }
        });
        return;
      }
      case 'FieldRef': {
        const path = requireMember(record, 'path');
        if (!Array.isArray(path) || path.some((item) => typeof item !== 'string')) {
          throw new TypeError('FilterValue FieldRef requires a string-array "path"');
        }
        writePayloadFrame(writer, 7, () => {
          writer.writeMapHeader(1);
          writer.writeUnsigned(0);
          writer.writeArrayHeader(path.length);
          for (const item of path) {
            writer.writeStr(item);
          }
        });
        return;
      }
      case 'QueryRef': {
        const alias = requireMember(record, 'alias');
        if (typeof alias !== 'string') throw new TypeError('FilterValue QueryRef requires a string "alias"');
        const path = record['path'] ?? null;
        writePayloadFrame(writer, 8, () => {
          if (typeof path === 'string') {
            writer.writeMapHeader(2);
            writer.writeUnsigned(0);
            writer.writeStr(alias);
            writer.writeUnsigned(1);
            writer.writeStr(path);
          } else if (path === null || path === undefined) {
            writer.writeMapHeader(1);
            writer.writeUnsigned(0);
            writer.writeStr(alias);
          } else {
            throw new TypeError('FilterValue QueryRef "path" must be a string or null');
          }
        });
        return;
      }
      case 'FnCall':
        // `FnCall` is a DERIVED struct (not an externally tagged enum): the
        // id-9 frame payload is the `Single<T>` indexed map {0: bare FnCall
        // struct map} (oracle `filter_value_tests.rs` lines 51-58). The
        // `Single` dispatch consumes one budget level, as on the read side.
        writePayloadFrame(writer, 9, () => {
          writer.writeMapHeader(1);
          writer.writeUnsigned(0);
          writeFnCall(writer, requireMember(record, 'call'), budget - 1);
        });
        return;
      case 'Expr':
        // `FilterExpr` is a DERIVED struct (not an externally tagged enum):
        // the outer id-10 frame is the `FilterValue` variant, and the payload
        // is the `Single<T>` indexed map {0: bare FilterExpr struct map}
        // (oracle `filter_value_tests.rs` lines 60-70). The `Single` dispatch
        // consumes one budget level, as on the read side.
        writePayloadFrame(writer, 10, () => {
          writer.writeMapHeader(1);
          writer.writeUnsigned(0);
          writeFilterExpr(writer, requireMember(record, 'expr'), budget - 1);
        });
        return;
      case 'Cond':
        // `Cond` is likewise a DERIVED struct: the id-11 frame payload is the
        // `Single<T>` map {0: bare Cond struct map} (oracle lines 72-92).
        writePayloadFrame(writer, 11, () => {
          writer.writeMapHeader(1);
          writer.writeUnsigned(0);
          writeCond(writer, requireMember(record, 'cond'), budget - 1);
        });
        return;
      case 'Param': {
        const name = requireMember(record, 'name');
        if (typeof name !== 'string') throw new TypeError('FilterValue Param requires a string "name"');
        writePayloadFrame(writer, 12, () => {
          writer.writeMapHeader(1);
          writer.writeUnsigned(0);
          writer.writeStr(name);
        });
        return;
      }
      default:
        throw new TypeError(`FilterValue requires a known "variant" discriminator, got ${String(variant)}`);
    }
  },
};
