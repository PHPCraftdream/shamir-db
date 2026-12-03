/**
 * Round C2 acceptance item 4: the terminal-only payload variants of the two
 * roots, driven by the GENERATED field tables (`DB_REQUEST_PAYLOAD_FIELDS`,
 * `DB_RESPONSE_PAYLOAD_FIELDS`).
 *
 * Every new shared `root` accept vector decodes to its EXACT named-form value
 * (sample values derived by hand from the snapshot and the Rust oracles
 * `roots_side/request_tests.rs` / `attribute_matrix_tests.rs`) and re-encodes
 * byte for byte. Every `Option` FIELD covers BOTH cases (`Some` from the
 * vector where present, otherwise constructed per field type; `None` by
 * encoding `null`). The two reject vectors pin the Rust
 * `decode` class for a wrong member type and a missing required member.
 *
 * Exhaustiveness control: the set of variants the codec supports equals the
 * set the generated tables select (recomputed INDEPENDENTLY from the
 * snapshot), and every `root` accept vector is either handled or in an
 * explicit, count-checked outside list.
 */

import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

import { UnsupportedRootVariantError, WireStrictError } from '../../primitives/errors.js';
import {
  DB_REQUEST_IDS,
  DB_REQUEST_PAYLOAD_ENUMS,
  DB_REQUEST_PAYLOAD_FIELDS,
  DB_RESPONSE_IDS,
  DB_RESPONSE_PAYLOAD_FIELDS,
} from '../../ids/generated/ids.gen.js';
import { SLICE_ENUMS, SLICE_EXT_ENUMS, SLICE_NEWTYPES } from '../../ids/generated/nested.gen.js';
import { decodeDbRequest, encodeDbRequest } from '../request.js';
import { decodeDbResponse, encodeDbResponse } from '../response.js';
import type { RootStructField } from '../common.js';

interface VectorRecord {
  readonly name: string;
  readonly family: string;
  readonly type: string;
  readonly kind: 'accept' | 'reject';
  readonly hex: string;
  readonly error?: string;
  readonly variant?: string;
  readonly nilForm?: boolean;
}

const vectors = JSON.parse(readFileSync(new URL(
  '../../../../../../../../query/shamir-query-types/src/wire/tests/wire_dictionary/vectors/numeric_vectors.json',
  import.meta.url,
), 'utf8')) as readonly VectorRecord[];

interface SnapshotVariant {
  readonly wire: string;
  readonly shape: string;
  readonly fields?: readonly { readonly wire: string; readonly type: string }[];
}

const snapshot = JSON.parse(readFileSync(new URL(
  '../../../../../../../../../docs/guide-docs/client-server-protocol-spec/wire-dictionary.json',
  import.meta.url,
), 'utf8')) as { readonly types: Record<string, { readonly variants: readonly SnapshotVariant[] }> };

function bytesOfHex(hex: string): Uint8Array {
  if (hex.length === 0 || hex.length % 2 !== 0 || !/^[0-9a-f]*$/.test(hex)) {
    throw new Error(`malformed vector hex "${hex}"`);
  }
  const out = new Uint8Array(hex.length / 2);
  for (let i = 0; i < out.length; i += 1) {
    out[i] = Number.parseInt(hex.slice(i * 2, i * 2 + 2), 16);
  }
  return out;
}

function hexOf(bytes: Uint8Array): string {
  return Array.from(bytes)
    .map((byte) => byte.toString(16).padStart(2, '0'))
    .join('');
}

const PAYLOAD_TABLES = {
  DbRequest: DB_REQUEST_PAYLOAD_FIELDS as unknown as Readonly<Record<string, readonly RootStructField[]>>,
  DbResponse: DB_RESPONSE_PAYLOAD_FIELDS as unknown as Readonly<Record<string, readonly RootStructField[]>>,
} as const;

// Round C4d: the seeded NEWTYPE-over-slice-enum payload variants (the
// payload IS the enum value) — supported at the root like a payload variant,
// but carried in `DB_REQUEST_PAYLOAD_ENUMS`, not the member-map tables.
const PAYLOAD_ENUM_TABLES: Readonly<Record<string, Readonly<Record<string, string>>>> = {
  DbRequest: DB_REQUEST_PAYLOAD_ENUMS as unknown as Readonly<Record<string, string>>,
  DbResponse: {},
};

/** True when the root variant payload is supported (member-map or enum table). */
function supportsPayload(type: string, variant: string): boolean {
  return variant in PAYLOAD_TABLES[type as keyof typeof PAYLOAD_TABLES] || variant in PAYLOAD_ENUM_TABLES[type]!;
}

interface IdEntry {
  readonly id: number;
  readonly unit: boolean;
}

const ID_TABLES: Readonly<Record<string, Readonly<Record<string, IdEntry>>>> = {
  DbRequest: DB_REQUEST_IDS as unknown as Readonly<Record<string, IdEntry>>,
  DbResponse: DB_RESPONSE_IDS as unknown as Readonly<Record<string, IdEntry>>,
};

/** The decoded named-form payload of each added terminal accept vector. */
const SAMPLES: Readonly<Record<string, Record<string, unknown>>> = {
  'dbrequest-tx-rollback': { db: 'db0', tx_handle: 9 },
  'dbrequest-change-password-challenge': { client_nonce_cp: new Uint8Array([1, 2, 3]) },
  'dbrequest-set-superuser': { user: 'bob', on: true, hmac: 'beef' },
  'dbrequest-set-superuser-none': { user: 'bob', on: true, hmac: null },
  'dbrequest-set-replicator': { user: 'carol', on: false, hmac: null },
  'dbrequest-list-api-tokens': { for_user: null, hmac: 'bad1' },
  'dbrequest-revoke-api-token': { id: 'tok', hmac: null },
  'dbrequest-revoke-user-tokens': { user: null, hmac: 'bee2' },
  'dbrequest-get-ddl-op-status': { db: 'db0', repo: 'main', table: 'users', op_id: 'op-1' },
  'dbresponse-as-of-visibility-timeout': {
    code: 'timeout',
    message: 'waited',
    requested: 5,
    visible_through: 6,
    blocking_version: 7,
  },
  'dbresponse-user-created': { name: 'alice', user_id: new Uint8Array([0xab, 0xcd]) },
  'dbresponse-superuser-set': { user: 'bob', on: true },
  'dbresponse-replicator-set': { user: 'carol', on: false },
  'dbresponse-api-user-tokens-revoked': { count: 3 },
  'dbresponse-error': { code: 'not_found', message: 'no row' },
  'dbresponse-tx-opened': { tx_handle: 9, snapshot_version: 10, isolation: 'snapshot' },
  'dbresponse-change-password-challenge': {
    server_nonce_cp: new Uint8Array([1, 2, 3, 4]),
    salt: new Uint8Array([0xaa, 0xaa]),
    kdf_memory_kb: 19456,
    kdf_time: 2,
    kdf_parallelism: 1,
    kdf_argon2_version: 19,
  },
};

const ADDED_NAMES = Object.keys(SAMPLES);

const rootVectors = vectors.filter((vector) => vector.family === 'root');
const rootAccepts = rootVectors.filter((vector) => vector.kind === 'accept');

function inSlice(type: string, variant: string | undefined): boolean {
  if (variant === undefined) {
    return false;
  }
  const entry = ID_TABLES[type]?.[variant];
  if (entry === undefined) {
    return false;
  }
  return entry.unit || supportsPayload(type, variant);
}

function decodeOf(type: string): (bytes: Uint8Array) => Record<string, unknown> {
  return type === 'DbRequest' ? (bytes) => decodeDbRequest(bytes) : (bytes) => decodeDbResponse(bytes);
}

function encodeOf(type: string): (value: object) => Uint8Array {
  return type === 'DbRequest'
    ? (value) => encodeDbRequest(value as { op: string })
    : (value) => encodeDbResponse(value as { kind: string });
}

function tagOf(type: string): 'op' | 'kind' {
  return type === 'DbRequest' ? 'op' : 'kind';
}

/** Rust type name of a path-carrying type text (`crate::x::Y` → `Y`). */
function shortName(type: string): string {
  const at = type.lastIndexOf('::');
  return at === -1 ? type : type.slice(at + 2);
}

interface LocalSerde {
  readonly name: string;
  readonly value?: string;
}
interface LocalField {
  readonly wire: string;
  readonly type: string;
  readonly serde?: readonly LocalSerde[];
}

function unwrap(type: string): string {
  const option = /^Option<(.+)>$/.exec(type);
  let inner = option !== null ? option[1]! : type;
  const vec = /^Vec<(.+)>$/.exec(inner);
  if (vec !== null) {
    inner = vec[1]!;
  }
  return inner;
}

function terminal(base: string): boolean {
  return (
    base === 'bool' ||
    base === 'String' ||
    base === 'Vec<u8>' ||
    base === 'Vec<String>' ||
    /^[ui](8|16|32|64)$/.test(base)
  );
}

const ADAPTER_SEEDS: ReadonlySet<string> = new Set(['DurabilityOverride', 'TableRef', 'TransactionInfo', 'RecordId']);

/**
 * Supported-field membership: no `flatten`, no `deserialize_with`, no
 * `with` beyond `serde_bytes` on exact `Vec<u8>` or the pinned
 * `record_id_wire` on exactly `RecordId` (the C4c-2 continuation rule of
 * `memberTag` in `ids/generate-ids.ts`), and `Vec<u8>` is
 * terminal `bytes` ONLY under `with: serde_bytes` (an unannotated
 * `Vec<u8>` is not admissible). A member is admissible when it is
 * supported and its unwrapped base is terminal, in `slice`, or one of
 * the closed adapter seeds (an adapter-owned member resolves through the
 * registry, never through a table). Shared at MODULE level (correctly
 * ordered before every caller) so `sliceSelection` and
 * `selectedPayloadVariants` read the ONE declaration — a scoped const
 * here would be a use-before-init (TDZ) hazard for the later caller.
 */
function memberSupported(field: LocalField, slice: ReadonlySet<string>): boolean {
  const facts = field.serde ?? [];
  if (
    !facts.every(
      (fact) =>
        fact.name !== 'flatten' &&
        // `deserialize_tx_isolation` is bytes-neutral (it validates the
        // already-decoded declaration index), so it does not change the
        // wire rule: tx_begin stays covered. Every OTHER
        // `deserialize_with` still excludes the member.
        (fact.name !== 'deserialize_with' || fact.value === 'deserialize_tx_isolation') &&
        // Round C4c-2: `serde_bytes` on exact `Vec<u8>` AND the pinned
        // `record_id_wire` on EXACTLY `RecordId` (shortName of the RAW
        // type, mirroring `memberTag`); every other `with` excludes.
        (fact.name !== 'with' ||
          (fact.value === 'serde_bytes' && field.type === 'Vec<u8>') ||
          (fact.value === 'record_id_wire' && shortName(field.type) === 'RecordId')),
    )
  ) {
    return false;
  }
  if (field.type === 'Vec<u8>' && !facts.some((fact) => fact.name === 'with' && fact.value === 'serde_bytes')) {
    return false;
  }
  const base = shortName(unwrap(field.type));
  return terminal(base) || slice.has(base) || ADAPTER_SEEDS.has(base);
}

// Round C4d: the INDEPENDENT root-qualified enum-payload seed (the mirror of
// `ROOT_ENUM_PAYLOAD_SEEDS` in `ids/nested-seeds.ts`). The keys are
// ROOT-QUALIFIED (`<root>:<wire>`, e.g. `DbRequest:repl`) — a bare variant
// wire name is ambiguous across the two roots, whose variant id spaces are
// independent declarations; the root qualification is what keeps another
// root carrying the SAME wire name out.
const ROOT_ENUM_PAYLOAD_SEEDS: ReadonlySet<string> = new Set(['DbRequest:repl']);

// Round C4a: the externally tagged enums whose unit/struct-variant numeric
// bytes a converted oracle pins with exact goldens (`visibility_tests.rs`
// lines 43-113, `tagged/list_op_tests.rs` lines 44-112 and
// `untagged/group_ref_tests.rs` lines 14-87); the seed list mirrors
// `EXT_ENUM_ORACLE_SEEDS` in `ids/generate-nested.ts`.
const EXT_ENUM_SEEDS: ReadonlySet<string> = new Set([
  'VisibilityWait', 'VisibilityState', 'ListOp', 'GroupRef',
  // Round C4d: `ReplRequest` (mirrors `EXT_ENUM_ORACLE_SEEDS`).
  'ReplRequest',
]);

/**
 * The INDEPENDENT slice-variant rule over the snapshot (the oracle): the
 * fixed-point selection of round C3 (verdict `indexed` plain unit enums,
 * TRANSPARENT newtypes over a terminal, and DERIVED plain structs — `impl`
 * `derived`, no `flatten`, no `deserialize_with`, no `with` beyond
 * `serde_bytes` on exact `Vec<u8>` — whose unwrapped member bases are
 * terminal or in the slice), then a root variant is in the payload slice
 * when it is a non-empty struct whose members are all supported (terminal —
 * `Vec<u8>` only under `with: serde_bytes` — or slice types) or a newtype
 * over a slice STRUCT.
 */
function sliceSelection(): ReadonlySet<string> {
  const types = snapshot.types as Record<
    string,
    {
      readonly kind?: string;
      readonly verdict?: string;
      readonly impl?: string;
      readonly serde?: readonly LocalSerde[];
      readonly variants?: readonly { readonly wire: string; readonly shape: string }[];
      readonly fields?: readonly LocalField[];
    }
  >;
  const slice = new Set<string>(['SecretString']);
  // Supported-field membership and the closed adapter seeds live at the
  // module level (see `memberSupported` above).
  let changed = true;
  while (changed) {
    changed = false;
    for (const name of Object.keys(types)) {
      const entry = types[name]!;
      if (slice.has(name)) continue;
      const extSeed =
        entry.kind === 'enum' && EXT_ENUM_SEEDS.has(name) && entry.impl === 'derived';
      if (entry.verdict !== 'indexed' && !extSeed) continue;
      if (entry.kind === 'enum') {
        const variants = entry.variants ?? [];
        if (variants.length > 0 && variants.every((variant) => variant.shape === 'unit')) {
          slice.add(name);
          changed = true;
        } else if (EXT_ENUM_SEEDS.has(name)) {
          slice.add(name);
          changed = true;
        }
      } else if (entry.kind === 'newtype') {
        const fields = entry.fields ?? [];
        // Only TRANSPARENT newtypes over a terminal are eligible (the
        // top-level `serde` facts must carry the `transparent` attribute).
        if (!(entry.serde ?? []).some((fact) => fact.name === 'transparent')) continue;
        if (fields.length === 1 && terminal(fields[0]!.type)) {
          slice.add(name);
          changed = true;
        }
      } else if (entry.kind === 'struct') {
        // The slice rule admits DERIVED plain structs only: the snapshot's
        // `impl` must be `derived` (a missing `impl` is not proof of
        // `#[derive(Serialize, Deserialize)]`).
        if (entry.impl !== 'derived') continue;
        const fields = entry.fields ?? [];
        if (fields.length === 0) continue;
        const supported = fields.every((field) => memberSupported(field, slice));
        const allIn =
          supported &&
          fields.every((field) => {
            const base = shortName(unwrap(field.type));
            return terminal(base) || slice.has(base);
          });
        if (allIn) {
          slice.add(name);
          changed = true;
        }
      }
    }
  }
  return slice;
}

/**
 * Round C4d: the INDEPENDENT selector for the `<ROOT>_PAYLOAD_ENUMS` tables
 * (the oracle the generated enum-payload table is held against): a NEWTYPE
 * root variant carrying EXACTLY one member whose inner type is a slice
 * EXTERNALLY TAGGED ENUM, admitted ONLY behind the root-qualified seed key
 * `${root}:${wire}` — so another root reusing the wire name `repl` (or any
 * other seeded name) cannot join, and a newtype over a slice STRUCT or a
 * transparent newtype is never admitted here.
 */
function selectedEnumPayloadVariants(root: string, slice: ReadonlySet<string>): readonly string[] {
  const selected: string[] = [];
  const types = snapshot.types as Record<
    string,
    {
      readonly kind?: string;
      readonly serde?: readonly { readonly name: string }[];
      readonly variants?: readonly { readonly shape: string }[];
    }
  >;
  for (const variant of snapshot.types[root]!.variants) {
    if (variant.shape !== 'newtype') continue;
    const fields = variant.fields ?? [];
    if (fields.length !== 1) continue;
    const base = shortName(fields[0]!.type);
    const entry = types[base];
    if (
      ROOT_ENUM_PAYLOAD_SEEDS.has(`${root}:${variant.wire}`) &&
      EXT_ENUM_SEEDS.has(base) &&
      slice.has(base) &&
      entry !== undefined &&
      entry.kind === 'enum' &&
      // Externally tagged (no enum-level `flatten`) and NOT an all-unit
      // enum: at least one non-unit variant (mirrors `payloadEnumType`).
      !(entry.serde ?? []).some((fact) => fact.name === 'flatten') &&
      (entry.variants ?? []).some((candidate) => candidate.shape !== 'unit')
    ) {
      selected.push(variant.wire);
    }
  }
  return selected;
}

/** The INDEPENDENT root payload selection (member map): the C3 variant rule
 * plus the C4c-2 seeded adapter gate, over `sliceSelection()`. */
function selectedPayloadVariants(root: string): readonly string[] {
  interface LocalField {
    readonly wire: string;
    readonly type: string;
  }
  const types = snapshot.types as Record<string, { readonly kind?: string }>;
  const slice = sliceSelection();
  const PAYLOAD_ADAPTER_SEEDS: ReadonlySet<string> = new Set(['get_record', 'tx_committed']);
  const selected: string[] = [];
  for (const variant of snapshot.types[root]!.variants) {
    if (variant.shape === 'unit' || !variant.fields || variant.fields.length === 0) {
      continue;
    }
    if (variant.shape === 'newtype') {
      const base = shortName(variant.fields[0]!.type);
      const structEntry = types[base];
      // Round C4d: a NEWTYPE over a slice EXTERNALLY TAGGED ENUM carries the
      // enum value itself, admitted ONLY behind the root-qualified seed key
      // `DbRequest:repl` (mirrors `ROOT_ENUM_PAYLOAD_SEEDS` in
      // `ids/nested-seeds.ts`) — into `DB_REQUEST_PAYLOAD_ENUMS`, so the
      // member-map payload selection here EXCLUDES the seeded enum variant.
      if (slice.has(base) && structEntry !== undefined && structEntry.kind === 'struct') {
        selected.push(variant.wire);
      }
      continue;
    }
    const ridesAdapter = (variant.fields as readonly LocalField[]).some((field) =>
      ADAPTER_SEEDS.has(shortName(unwrap(field.type))));
    if (ridesAdapter && !PAYLOAD_ADAPTER_SEEDS.has(variant.wire)) {
      continue;
    }
    const allIn = (variant.fields as readonly LocalField[]).every((field) => memberSupported(field, slice));
    if (allIn) {
      selected.push(variant.wire);
    }
  }
  return selected;
}

describe('round C2 terminal payload variants: vectors', () => {
  it('every added terminal accept vector decodes to its EXACT named form and re-encodes byte for byte', () => {
    const failures: string[] = [];
    for (const name of ADDED_NAMES) {
      const vector = rootAccepts.find((candidate) => candidate.name === name);
      if (vector === undefined) {
        failures.push(`missing accept vector "${name}"`);
        continue;
      }
      const decoded = decodeOf(vector.type)(bytesOfHex(vector.hex));
      const expected = { [tagOf(vector.type)]: vector.variant, ...SAMPLES[name] };
      if (JSON.stringify(decoded) !== JSON.stringify(expected)) {
        failures.push(`${name}: decoded ${JSON.stringify(decoded)} != ${JSON.stringify(expected)}`);
        continue;
      }
      const reEncoded = encodeOf(vector.type)(decoded);
      if (hexOf(reEncoded) !== vector.hex) {
        failures.push(`${name}: re-encoded ${hexOf(reEncoded)} != ${vector.hex}`);
      }
    }
    expect(failures, `${ADDED_NAMES.length} added vectors`).toEqual([]);
    expect(ADDED_NAMES.length).toBe(17);
  });

  it('every Option MEMBER covers BOTH cases: a typed Some and None, per field', () => {
    /** A valid `Some` payload for each generated terminal field type. */
    function someValueOf(field: RootStructField): unknown {
      if (field.type in SLICE_ENUMS) {
        return (SLICE_ENUMS as Readonly<Record<string, readonly string[]>>)[field.type]![0]!;
      }
      if (field.type in SLICE_NEWTYPES) {
        return (SLICE_NEWTYPES as Readonly<Record<string, string>>)[field.type] === 'bytes'
          ? new Uint8Array([0xd4])
          : 1;
      }
      // Round C4a: an externally tagged enum member takes its unit variant
      // wire name (the C3 unit-enum named form).
      if (field.type in SLICE_EXT_ENUMS) {
        // A unit variant takes its wire name directly; a struct variant needs
        // `{ variant, ...fields }` built from the table's first variant.
        const table = (SLICE_EXT_ENUMS as unknown as Readonly<Record<string, {
          variants: readonly { wire: string; unit: boolean; fields: readonly { wire: string }[] }[];
        }>>)[field.type]!;
        const first = table.variants[0]!;
        if (first.unit) {
          return first.wire;
        }
        const payload: Record<string, unknown> = { variant: first.wire };
        for (const member of first.fields) {
          payload[member.wire] = someValueOf(member as unknown as RootStructField);
        }
        return payload;
      }
      switch (field.type) {
        case 'string':
          return 'opt-some';
        case 'bytes':
          return new Uint8Array([0xd4]);
        case 'bool':
          return true;
        case 'string-array':
          return ['opt'];
        default:
          return field.type.startsWith('u') ? 1 : -1;
      }
    }

    const failures: string[] = [];
    let checked = 0;
    for (const [type, table] of Object.entries(PAYLOAD_TABLES)) {
      for (const [wire, fields] of Object.entries(table)) {
        const optionFields = fields.filter((field) => field.option);
        if (optionFields.length === 0) {
          continue;
        }
        const vector = rootAccepts.find((candidate) => candidate.type === type && candidate.variant === wire);
        if (vector === undefined) {
          failures.push(`no accept vector for Option variant ${type}.${wire}`);
          continue;
        }
        const decoded = decodeOf(type)(bytesOfHex(vector.hex));
        for (const field of optionFields) {
          // SOME: a constructed, type-correct value for THIS field alone.
          const someForm: Record<string, unknown> = { ...decoded, [field.wire]: someValueOf(field) };
          const someBytes = encodeOf(type)(someForm);
          const someDecoded = decodeOf(type)(someBytes);
          if (JSON.stringify(someDecoded) !== JSON.stringify(someForm)) {
            failures.push(`${type}.${wire}.${field.wire}: Some decoded ${JSON.stringify(someDecoded)} != ${JSON.stringify(someForm)}`);
            continue;
          }
          if (hexOf(encodeOf(type)(someDecoded)) !== hexOf(someBytes)) {
            failures.push(`${type}.${wire}.${field.wire}: Some form does not round-trip stably`);
          }
          // NONE: null for THIS field alone (other fields keep the vector's values).
          const noneForm: Record<string, unknown> = { ...decoded, [field.wire]: null };
          const noneBytes = encodeOf(type)(noneForm);
          const noneDecoded = decodeOf(type)(noneBytes);
          if (JSON.stringify(noneDecoded) !== JSON.stringify(noneForm)) {
            failures.push(`${type}.${wire}.${field.wire}: None decoded ${JSON.stringify(noneDecoded)} != ${JSON.stringify(noneForm)}`);
            continue;
          }
          if (hexOf(encodeOf(type)(noneDecoded)) !== hexOf(noneBytes)) {
            failures.push(`${type}.${wire}.${field.wire}: None form does not round-trip stably`);
          }
          // With the other fields held fixed, Some and None of THIS field must differ.
          if (hexOf(someBytes) === hexOf(noneBytes)) {
            failures.push(`${type}.${wire}.${field.wire}: Some and None encodes are identical`);
          }
          checked += 1;
        }
      }
    }
    expect(failures).toEqual([]);
    // set_superuser.hmac, set_replicator.hmac, list_api_tokens.for_user,
    // list_api_tokens.hmac, revoke_api_token.hmac, revoke_user_tokens.user,
    // revoke_user_tokens.hmac, create_scram_user.hmac, tx_begin.isolation,
    // create_api_token.ttl_secs/mode/channels/databases/for_user/hmac,
    // fetch_next.page_size, api_token_created.databases, tx_commit.visibility_wait (C4a)
    expect(checked).toBe(18);
  });

  it('the generated root tables pin exactly 18 Option members (count derived, not assumed)', () => {
    const derived = Object.values(PAYLOAD_TABLES)
      .flatMap((table) => Object.values(table))
      .reduce((sum, fields) => sum + fields.filter((field) => field.option).length, 0);
    // Dynamic recount over DB_REQUEST_PAYLOAD_FIELDS/DB_RESPONSE_PAYLOAD_FIELDS.
    expect(derived).toBe(18);
  });

  it('an ABSENT Option member decodes to null (serde missing_field → None) and re-encodes as the None bytes', () => {
    // {11: {0: "bob", 1: true}} — set_superuser WITHOUT the hmac member at all.
    const bytes = new Uint8Array([0x81, 0x0b, 0x82, 0x00, 0xa3, 0x62, 0x6f, 0x62, 0x01, 0xc3]);
    const decoded = decodeDbRequest(bytes);
    expect(decoded).toEqual({ op: 'set_superuser', user: 'bob', on: true, hmac: null });
    // The absent-Option decode is byte-identical to the explicit-None form.
    expect(hexOf(encodeDbRequest(decoded))).toBe('810b8300a3626f6201c302c0');
  });

  it('an absent REQUIRED member still fails with the decode class', () => {
    // {7: {0: "db0"}} — tx_rollback without tx_handle (a non-Option member).
    const bytes = new Uint8Array([0x81, 0x07, 0x81, 0x00, 0xa3, 0x64, 0x62, 0x30]);
    try {
      decodeDbRequest(bytes);
      expect.unreachable('decode must reject the missing required member');
    } catch (err) {
      expect(err).toBeInstanceOf(WireStrictError);
      expect((err as WireStrictError).kind).toBe('decode');
    }
  });

  it('the two error-variant reject vectors fail with the Rust decode class', () => {
    const wrongType = vectors.find((vector) => vector.name === 'dbresponse-reject-error-wrong-member-type');
    const missing = vectors.find((vector) => vector.name === 'dbresponse-reject-error-missing-member');
    expect(wrongType?.error).toBe('decode');
    expect(missing?.error).toBe('decode');
    for (const vector of [wrongType, missing]) {
      try {
        decodeDbResponse(bytesOfHex(vector!.hex));
        expect.unreachable('decode must reject the malformed error frame');
      } catch (err) {
        expect(err).toBeInstanceOf(WireStrictError);
        expect((err as WireStrictError).kind).toBe('decode');
      }
    }
  });

  it('strictness on the encode side: wrong member type is a TypeError, missing required member is invalid-shape', () => {
    expect(() => encodeDbResponse({ kind: 'error', code: 7, message: 'no row' })).toThrowError(TypeError);
    expect(() => encodeDbResponse({ kind: 'error', code: 'not_found' })).toThrowError(
      expect.objectContaining({ kind: 'invalid-shape' }),
    );
    expect(() => encodeDbResponse({ kind: 'error', code: 'x', message: 'y', extra: 1 })).toThrowError(
      expect.objectContaining({ kind: 'invalid-shape' }),
    );
    // An Option member absent from the value is None and encodes as canonical nil.
    const absent = encodeDbRequest({ op: 'set_superuser', user: 'bob', on: true });
    expect(hexOf(absent)).toBe('810b8300a3626f6201c302c0');
    // A REQUIRED member that is explicitly null/undefined is NOT None: it flows
    // to its typed writer and is rejected (string members here).
    expect(() => encodeDbResponse({ kind: 'error', code: null, message: 'x' })).toThrowError(TypeError);
    expect(() => encodeDbResponse({ kind: 'error', code: undefined, message: 'x' })).toThrowError(TypeError);
    // An Option member that is explicitly undefined (not just absent) is None.
    const undefinedOption = encodeDbRequest({ op: 'set_superuser', user: 'bob', on: true, hmac: undefined });
    expect(hexOf(undefinedOption)).toBe('810b8300a3626f6201c302c0');
  });

  it('a variant outside the slice stays UnsupportedRootVariant on decode and encode', () => {
    for (const [type, wire] of [
      ['DbRequest', 'execute'],
      ['DbResponse', 'batch'],
    ] as const) {
      const entry = ID_TABLES[type]![wire]!;
      const frame = new Uint8Array([0x81, entry.id, 0x80]);
      try {
        decodeOf(type)(frame);
        expect.unreachable('decode must reject the unsupported variant');
      } catch (err) {
        expect(err).toBeInstanceOf(UnsupportedRootVariantError);
        expect((err as UnsupportedRootVariantError).variant).toBe(wire);
      }
      try {
        encodeOf(type)({ [tagOf(type)]: wire });
        expect.unreachable('encode must reject the unsupported variant');
      } catch (err) {
        expect(err).toBeInstanceOf(UnsupportedRootVariantError);
        expect((err as UnsupportedRootVariantError).variant).toBe(wire);
      }
    }
  });

  it('the supported payload variants equal the independently recomputed slice selection, per root', () => {
    expect(Object.keys(PAYLOAD_TABLES.DbRequest)).toEqual(selectedPayloadVariants('DbRequest'));
    expect(Object.keys(PAYLOAD_TABLES.DbResponse)).toEqual(selectedPayloadVariants('DbResponse'));
    // Round C4d: each generated per-root enum-payload table is compared
    // against the INDEPENDENT root-qualified selector (never a hardcoded
    // table key list), and the seeded variant stays OUT of the member-map
    // payload selection (it lives in the enum table only).
    const slice = sliceSelection();
    expect(Object.keys(PAYLOAD_ENUM_TABLES.DbRequest)).toEqual(selectedEnumPayloadVariants('DbRequest', slice));
    expect(Object.keys(PAYLOAD_ENUM_TABLES.DbResponse)).toEqual(selectedEnumPayloadVariants('DbResponse', slice));
    expect(selectedPayloadVariants('DbRequest')).not.toContain('repl');
    expect(selectedPayloadVariants('DbResponse')).not.toContain('repl');
  });

  it('the codec behaviourally supports exactly the generated selection, probed in both directions over the full inventory', () => {
    const throwsUnsupported = (run: () => unknown): boolean => {
      try {
        run();
      } catch (err) {
        return err instanceof UnsupportedRootVariantError;
      }
      return false;
    };
    for (const type of ['DbRequest', 'DbResponse'] as const) {
      const table = ID_TABLES[type]!;
      for (const [wire, entry] of Object.entries(table)) {
        const supported = entry.unit || supportsPayload(type, wire);
        expect(
          throwsUnsupported(() => encodeOf(type)({ [tagOf(type)]: wire })),
          `${type}.${wire} encode`,
        ).toBe(!supported);
        if (!entry.unit) {
          const frame = new Uint8Array([0x81, entry.id, 0x80]);
          expect(
            throwsUnsupported(() => decodeOf(type)(frame)),
            `${type}.${wire} decode`,
          ).toBe(!supported);
        }
      }
    }
  });

  it('a string with a lone surrogate is rejected on encode instead of being silently replaced', () => {
    expect(() => encodeDbResponse({ kind: 'error', code: '\uD800', message: 'x' })).toThrowError(TypeError);
    expect(() => encodeDbResponse({ kind: 'error', code: 'ok', message: 'a\uDC00b' })).toThrowError(TypeError);
  });

  it('every root accept vector is handled or in the explicit count-checked outside list', () => {
    const outside = rootAccepts.filter((vector) => !inSlice(vector.type, vector.variant));
    expect(outside.map((vector) => vector.name)).toEqual(['dbrequest-execute-frame-a']);
  });
});
