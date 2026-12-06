/**
 * Pure generator for the nested slice tables of the wire dictionary (round
 * C3, task #2030; round C4a adds the externally tagged enum family; round
 * C4c-1 adds the NEWTYPE variant of the externally tagged family, the
 * `usize`/`f64` terminals, fixed-size string arrays `[String; N]`, the
 * `FieldPath` alias and the pinned `BatchLimits` default functions; round
 * C4c-2 adds the adapter-owned family `SLICE_ADAPTERS` and admits
 * adapter-owned base types as struct members behind a closed, EMPTY seed
 * gate).
 *
 * `generateNestedTables(snapshot)` recomputes the SELECTION RULE over the
 * parsed snapshot and returns the exact text of the generated module
 * `nested.gen.ts`:
 * - `SLICE_ENUMS`: for every plain unit enum in the slice, its variant wire
 *   names in declaration order (the value on the wire is the bare unsigned
 *   declaration index, pinned by `shamir-wire-derive/src/lib.rs:121`
 *   `serialize_u64(#id)` / `indexed_keys.rs` `serialize_unit_variant`);
 * - `SLICE_EXT_ENUMS`: for every externally tagged derived enum of the slice
 *   (unit and struct variants only), the `deny_unknown_fields` flag and the
 *   ordered variant table (declaration index, wire name, unit flag, and for a
 *   struct variant its member table in declaration order with the same
 *   member facts as C3). The wire form is the Rust
 *   externally-tagged-enum grammar (`shamir-wire-derive/src/lib.rs:117-147`:
 *   a unit variant is the bare id, every payload variant the one-entry map
 *   `{id: payload}`, pinned by `converted/read_side/visibility_tests.rs` and
 *   `converted/read_side/untagged/aggregate_field_tests.rs`);
 * - `SLICE_NEWTYPES`: for every transparent newtype over a terminal, the
 *   inner terminal tag (`CursorId`/`RequestExecId` over `u64`); `SecretString`
 *   joins as `'string'` (hand-written transparent pass-through, pinned by
 *   `crates/foundation/shamir-types/src/entries/secret.rs` serialize/
 *   deserialize);
 * - `SLICE_STRUCTS`: for every plain struct in the slice, the
 *   `deny_unknown_fields` flag and the member table in declaration order
 *   (index, wire name, a type tag — a terminal tag or another slice type —
 *   the `option` flag, an optional `vec: true` for `Vec` of a slice type, an
 *   optional pinned fixed length `len` for a `[String; N]` member (round
 *   C4c-1, pinned by the `ResourceRef` Store/Table goldens in
 *   `converted/batch_side/resource_ref_tests.rs`), an optional pinned default
 *   value `dv` and the serde facts);
 * - `SLICE_ADAPTERS` (round C4c-2): for every ADAPTER-OWNED type of the
 *   closed `ADAPTER_ORACLE_SEEDS` list (a hand-written type whose exact
 *   numeric bytes a converted oracle pins but whose byte rule is bespoke and
 *   can never be expressed by the table grammar), one row naming the adapter
 *   module (`adapter`, derived from the type name) and the snapshot member
 *   count (`members`, read from the snapshot — the drift controls prove the
 *   rows come from the snapshot, not from a hard-coded table). The family is
 *   DATA ONLY: no adapter is registered by generation; the runtime registry
 *   (`wire-dict/adapters/registry.ts`) is filled by later rounds, one file
 *   per adapter.
 *
 * SELECTION RULE (fixed point over `types`): verdict `indexed` AND (a plain
 * unit enum | a transparent newtype over a terminal | a DERIVED plain struct
 * with at least one field, no `flatten`, no `deserialize_with`, no `with`
 * other than `serde_bytes` on `Vec<u8>`, whose every member's unwrapped base
 * type is terminal or in the slice) | an EXTERNALLY TAGGED derived enum whose
 * variants are all `unit`, NEWTYPE or `struct`, whose enum-level `tag`/`content`/
 * `untagged` metadata describes the NAMED form and does not exclude, with no
 * `flatten` representation and no byte-changing `with` / `deserialize_with`
 * (except `serde_bytes` on `Vec<u8>`), whose struct/newtype-variant
 * members are terminal, `Option`/`Vec` of terminal or another slice type, AND
 * whose numeric bytes a Rust oracle in `wire/codec/tests/derive/converted/`
 * pins with exact golden literals — that last clause is external knowledge, so
 * the admissible enums are SEEDED in `EXT_ENUM_ORACLE_SEEDS` below and the
 * seed list is closed. The same oracle rule governs the STRUCT closure: a
 * struct whose eligibility DEPENDS on a widened fact (round C4c-1: a
 * `usize`/`f64`/fixed `[String; N]` terminal, or a member whose type is one
 * of that round's own slice additions; round C4gh: `Vec<T>` members over
 * C4c-1 slice additions and widened fixed-length array pins) is admitted
 * only through the closed `STRUCT_ORACLE_SEEDS` list below, whose seed sets
 * name the exact structs. Round C4c-1 admitted the widened `ResourceRef`
 * grammar (so the `ChmodOp`/`ChownOp`/`ChgrpOp` closures over it enter the
 * slice); round C4gh adds SEVEN own exact-byte seeds, each pinned in its
 * own cited converted oracle — NOT one oracle for all:
 * - `OrderBy`: `converted/read_side/clause/order_by_clause_tests.rs`
 *   (`ORDER_EMPTY` line 24, `ORDER_TWO_ITEMS` lines 28-31);
 * - `OrderByItem`: `converted/read_side/clause/order_by_tests.rs`
 *   (`ITEM_FULL` line 19, `ITEM_ABSENT` line 26);
 * - `ChgrpOp`/`ChmodOp`/`ChownOp`:
 *   `converted/batch_side/small_ops/access_ops_tests/chmod_chown_tests.rs`
 *   lines 18-31, 42-91;
 * - `PurgeHistoryOp`: `converted/batch_side/small_ops/purge_tests.rs`
 *   (nested frames from line 127 on);
 * - `AlterSubscriptionOp`:
 *   `converted/ddl_side/repo_repl_source_tests/subscription_tests.rs`
 *   lines 52-57 (see `STRUCT_ORACLE_SEEDS` for the full list).
 * A widened-eligibility struct without a pinning oracle fails closed and
 * stays OUT (`ActivityPage` closes over `ActivityRow`, and it has no
 * converted exact-byte oracle: plan §1.3, and it appears only as a
 * roundtrip sample in `converted/roots_side/response_tests.rs:236-240`;
 * it remains the ONLY unseeded exclusion). Hand-written `indexed` types stay
 * out of the generic struct table; the ones whose exact bytes a converted
 * oracle pins with golden literals join the closed adapter family instead
 * (`ADAPTER_ORACLE_SEEDS` in `./nested-seeds.ts` — round C4c-2 re-evaluated
 * the `DurabilityOverride` oracle and admitted it), while the rest (`ByteBuf`)
 * stays out entirely. `Option`/`Vec` wrappers are transparent for membership;
 * round C4c-2 additionally admits an ADAPTER-OWNED base type as a struct
 * member (resolving through the runtime registry), and a struct whose
 * eligibility rides that widening joins only through the closed (round C4f
 * item 4 seeds `StatusRepository` into it) `ADAPTER_MEMBER_STRUCT_SEEDS`
 * list, so the selection changes ONLY by that closed seeding. `SecretString`
 * is seeded in (see the oracle above).
 *
 * The function FAILS CLOSED: an unpinned `skip_serializing_if` value (only
 * `Option::is_none`, `is_false`, `Vec::is_empty`,
 * `FkAction::is_no_action` are pinned), an unpinned default (only
 * `default_repo` = "main", `default_query_version` = 0, the Rust `Default`
 * of `Option`/`Vec`/`bool`/integers/`String`, the `#[default]` variants
 * of `FkAction` (`no_action`, fk_action.rs:44-52), `UpdateReturnMode`
 * (`changed`, ops/write/types.rs:17-25), `ReplDirection` (`pull`) and
 * `ReplMode` (`read_only`), admin/types/repl/repl_ops.rs:68-94, and — round
 * C4c-1 — the ten `BatchLimits` default functions of
 * `src/ops/batch/req/batch_limits.rs` (50, 10, 30, 10485760, 4, 1000,
 * 10000, 1000000, 100000, 1000000; pinned byte for byte by the
 * `LIMITS_NUMERIC`/`LIMITS_NAMED` goldens of
 * `converted/roots_side/execute_oracle_tests.rs` lines 200-220, asserted at
 * lines 618-632) or a member outside the slice aborts the generation instead
 * of guessing a byte rule. A member type the snapshot does not define is
 * equally fail-closed EXCEPT for the single closed `MEMBER_TYPE_ALIASES`
 * entry below: `FieldPath` is a plain `pub type FieldPath = Vec<String>`
 * alias (read/core/field_path.rs:2, NOT a snapshot type), and the alias is
 * pinned by the `AggregateField` goldens (the `Field` payload is a bare
 * string array: `0x91 0xa1 78` for `["x"]` and `0x90` for the empty vector,
 * `converted/read_side/untagged/aggregate_field_tests.rs` lines 15-27).
 *
 * The function is pure and never mutates its input; the drift test
 * `ids/__tests__/ids-drift.test.ts` regenerates this text and asserts
 * equality with the committed `nested.gen.ts`.
 */

import {
  ADAPTER_MEMBER_STRUCT_SEEDS,
  BASE58_MEMBER_FIELD_SEEDS,
  BASE58_WITH_FACTS,
  C4C1_SLICE_ADDITIONS,
  C4GH_COMPACT_NAMES,
  C4GH_SLICE_ADDITIONS,
  DEFAULT_FNS,
  BASE58_MEMBER_STRUCT_SEEDS,
  C4F_SLICE_ADDITIONS,
  DOUBLE_OPTION_STRUCT_SEEDS,
  ENUM_DEFAULTS,
  EXT_ENUM_BOX_MEMBER_SEEDS,
  EXT_ENUM_ORACLE_SEEDS,
  EXT_ENUM_VARIANT_FORM_SEEDS,
  FIXED_BYTE_ARRAY,
  FIXED_STRING_ARRAY,
  GRAMMAR_SLICE_ADDITIONS,
  MEMBER_TYPE_ALIASES,
  PLAIN_SERDE_EXT_ENUMS,
  STRUCT_ORACLE_SEEDS,
  ROOT_ENUM_PAYLOAD_SEEDS,
  ROOT_ADAPTER_PAYLOAD_SEEDS,
  TUPLE_PAIR_STRUCT_SEEDS,
  VEC_FIELD_PATH_MEMBER_SEEDS,
} from './nested-seeds.js';
// Round C4k: the round's own seed file AUGMENTS these two lists with `FieldRuleDto`.
import { C4K_ADAPTER_MODULE_NAMES as ADAPTER_MODULE_NAMES, C4K_ADAPTER_ORACLE_SEEDS as ADAPTER_ORACLE_SEEDS } from '../c4k-seeds.js';
import { C4J2_SLICE_ADDITIONS, PINNED_DESERIALIZE_WITH, QUALIFIED_SKIP_VALUES, VEC_VEC_STRING_MEMBER_SEEDS } from './pinned-member-facts.js';
export { ROOT_ADAPTER_PAYLOAD_SEEDS }; // round C4j2: the closure-gate additions set lives in ./pinned-member-facts.js (C4J2_SLICE_ADDITIONS)
export { ROOT_ENUM_PAYLOAD_SEEDS };
/** Serde fact of a snapshot field or type. */
export interface SnapshotSerdeFact {
  readonly name: string;
  readonly value?: string;
}
/** Snapshot type entry (only the members the generator reads). */
interface SnapshotType {
  readonly kind?: string;
  readonly verdict?: string;
  readonly impl?: string;
  readonly serde?: readonly SnapshotSerdeFact[];
  readonly variants?: readonly {
    readonly wire: string;
    readonly shape: string;
    readonly fields?: readonly SnapshotField[];
  }[];
  readonly fields?: readonly SnapshotField[];
}
/** Snapshot field (only the members the generator reads). */
export interface SnapshotField {
  readonly wire: string;
  readonly type: string;
  readonly serde?: readonly SnapshotSerdeFact[];
}
interface Snapshot {
  readonly types: SnapshotTypes;
}
/** The `types` record of the parsed snapshot, keyed by Rust type name. */
export type SnapshotTypes = Readonly<Record<string, SnapshotType>>;
/** The closed list of terminal tags, mirrored from `generate-ids.ts`. */
const TERMINAL_TAGS = new Set([
  'u8', 'u16', 'u32', 'u64', 'i8', 'i16', 'i32', 'i64', 'f64', 'bool', 'string', 'bytes', 'string-array',
]);
/** `skip_serializing_if` values the byte rule can pin (see the module doc). */
const SKIP_VALUES = new Set(['Option::is_none', 'is_false', 'Vec::is_empty', 'FkAction::is_no_action', ...QUALIFIED_SKIP_VALUES]); // round C4j2: the path-qualified `is_false` alias (ConstraintsDto)
/** The exact double-option member type the pinned rule covers (round grammar). */
const DOUBLE_OPTION_TYPE = 'Option<Option<u64>>';
/** The exact tuple-pair member type the pinned rule covers (round grammar). */
const TUPLE_PAIR_TYPE = 'Vec<(u64, String)>';

/**
 * Round grammar gates (task #2114): does this struct's membership ride one
 * of the two new member forms? Each form is seeded through its own closed
 * list (`DOUBLE_OPTION_STRUCT_SEEDS` / `TUPLE_PAIR_STRUCT_SEEDS`).
 */
function structRidesDoubleOption(fields: readonly SnapshotField[]): boolean {
  return fields.some(
    (field) =>
      field.type === DOUBLE_OPTION_TYPE &&
      (field.serde ?? []).some((fact) => fact.name === 'deserialize_with' && fact.value === 'deserialize_double_option'),
  );
}

function structRidesTuplePair(fields: readonly SnapshotField[]): boolean {
  return fields.some((field) => field.type === TUPLE_PAIR_TYPE);
}
/**
 * Round C4f: the closed base58 `RecordId` member seed map — see
 * `BASE58_WITH_FACTS` / `BASE58_MEMBER_FIELD_SEEDS` in `./nested-seeds.ts`.
 */
function fieldRidesBase58Member(field: SnapshotField): boolean {
  // Audit hardening: exactly ONE `with` fact must ride the field; a duplicated or
  // extra `with` fact makes it a non-rider and the struct loop then fails closed.
  const facts = (field.serde ?? []).filter((candidate) => candidate.name === 'with');
  if (facts.length !== 1) return false;
  return BASE58_WITH_FACTS[facts[0]!.value ?? ''] === field.type;
}

function structRidesBase58Member(fields: readonly SnapshotField[]): boolean {
  return fields.some(fieldRidesBase58Member);
}

/**
 * Round C4f audit fix (edge case 1): the GENERIC closed
 * `EXT_ENUM_BOX_MEMBER_SEEDS` key completeness for one enum — every seed key
 * of THIS enum must have exactly one struct-shape variant (missing,
 * duplicated, or to unit/newtype mutated seeded arithmetic variant fails).
 * It is enforced BEFORE the generic all-unit enum selection branch in
 * `selectSliceTypes`, so a `SelectExpr` mutation from named to all-unit can
 * no longer bypass Box-variant completeness into `SLICE_ENUMS` (and the
 * same gate inside `extEnumAdmissible` keeps the named form excluded).
 */
function boxEnumSeedsComplete(
  name: string,
  variants: readonly { readonly wire: string; readonly shape: string }[],
): boolean {
  for (const key of Object.keys(EXT_ENUM_BOX_MEMBER_SEEDS)) {
    if (!key.startsWith(`${name}::`)) continue;
    const matches = variants.filter((variant) => variant.wire === key.slice(name.length + 2));
    if (matches.length !== 1 || matches[0]!.shape !== 'struct') return false;
  }
  return true;
}

/**
 * Audit hardening: the exact parent + field wire + `with` fact + member type
 * allowlist behind `BASE58_MEMBER_STRUCT_SEEDS` (see
 * `BASE58_MEMBER_FIELD_SEEDS` in `./nested-seeds.ts`). A seeded parent
 * carrying ANY base58 rider other than its single pinned field — an extra
 * base58 member, a renamed field, a different member wire, a duplicate or
 * unsupported `with` fact — fails closed.
 */
function base58FieldSeedsMatch(name: string, fields: readonly SnapshotField[]): boolean {
  const seeds = BASE58_MEMBER_FIELD_SEEDS[name];
  if (seeds === undefined) return false;
  const riders = fields.filter(fieldRidesBase58Member);
  if (riders.length !== 1) return false;
  const rider = riders[0]!;
  const seed = seeds[rider.wire];
  if (seed === undefined) return false;
  // Audit hardening: each pinned wire of the seed must occur EXACTLY ONCE in the
  // parent's ENTIRE fields list and that sole field must carry the pinned member type
  // and the single allowed `with` fact (a non-base58 duplicate fails closed).
  for (const wire of Object.keys(seeds)) {
    const matches = fields.filter((field) => field.wire === wire);
    if (matches.length !== 1) return false;
    const sole = matches[0]!;
    const withFacts = (sole.serde ?? []).filter((fact) => fact.name === 'with');
    if (sole.type !== seed.type || withFacts.length !== 1 || withFacts[0]!.value !== seed.fact) return false;
  }
  return rider.type === seed.type &&
    (rider.serde ?? []).filter((fact) => fact.name === 'with').every((fact) => fact.value === seed.fact);
}

/**
 * Round C4c-1 closure gate (extended round C4gh): does this struct's
 * membership depend on a widened fact (a `usize`/`f64`/fixed `[String; N]`
 * terminal, the C4gh-closed `FieldPath` alias, or a member whose base type
 * is one of the round's own C4c-1 or C4gh slice additions)? If so the
 * struct must be oracle-seeded (`STRUCT_ORACLE_SEEDS`) instead of silently
 * riding the widened closure.
 */
function structNeedsOracleSeed(fields: readonly SnapshotField[], slice: ReadonlySet<string>): boolean {
  return fields.some((field) => {
    const { inner } = unwrap(field.type);
    const base = shortName(inner);
    if (base === 'usize' || base === 'f64' || FIXED_STRING_ARRAY.test(base)) return true;
    // Round C4gh: the `FieldPath` alias admission is a widened fact too; round C4j2: the exact `Vec<Vec<String>>` form.
    if (base === 'FieldPath' || field.type === 'Vec<Vec<String>>') return true; // round C4gh alias; round C4j2 exact Vec<Vec<String>>
    // Round grammar: the two new member forms are widened facts themselves.
    if (structRidesDoubleOption([field]) || structRidesTuplePair([field])) return true;
    // Round C4d: the fixed-length BYTE array `[u8; N]` member grammar is a
    // widened fact (`FIXED_BYTE_ARRAY`, the `SchemaMigrationPredecessor`
    // checksum goldens) — the struct must be oracle-seeded.
    if (FIXED_BYTE_ARRAY.test(base)) return true;
    if (C4C1_SLICE_ADDITIONS.has(base) && slice.has(base)) return true;
    if (C4GH_SLICE_ADDITIONS.has(base) && slice.has(base)) return true;
    // Round C4f item 4: the adapter-membership slice addition `StatusRepository` is a
    // widened fact of its own round: a struct closing over it must be oracle-seeded
    // (`STRUCT_ORACLE_SEEDS`), like the two addition sets above.
    if (C4F_SLICE_ADDITIONS.has(base) && slice.has(base)) return true;
    // Round C4j2: the round's OWN additions (`C4J2_SLICE_ADDITIONS`, ./pinned-member-facts.js)
    // are widened facts — `Select` closes over the seeded `SelectItem`, `ReadQuery` over `Pagination`; unseeded riders fail closed.
    return GRAMMAR_SLICE_ADDITIONS.has(base) && slice.has(base) || C4J2_SLICE_ADDITIONS.has(base) && slice.has(base);
  });
}

/**
 * Round C4c-2 gate: does this struct's membership ride the adapter widening
 * (a member whose base type is adapter-owned)? If so the struct must be
 * oracle-seeded (`ADAPTER_MEMBER_STRUCT_SEEDS`) instead of silently riding
 * the widened closure.
 */
function structRidesAdapterMembership(fields: readonly SnapshotField[]): boolean {
  // Round C4f: a member riding the closed base58 form resolves through the
  // new member tag (`memberTag` below), NOT through the runtime registry —
  // it is not an adapter-membership ride.
  return fields.some(
    (field) => ADAPTER_ORACLE_SEEDS.has(shortName(unwrap(field.type).inner)) && !fieldRidesBase58Member(field),
  );
}

/** Unwrap one `Option`/`Vec` wrapper; returns the flags and the inner text. */
function unwrap(
  type: string,
): { option: boolean; vec: boolean; inner: string } {
  let option = false;
  let vec = false;
  let inner = type;
  const optionMatch = /^Option<(.+)>$/.exec(inner);
  if (optionMatch !== null) {
    option = true;
    inner = optionMatch[1]!;
  }
  const vecMatch = /^Vec<(.+)>$/.exec(inner);
  if (vecMatch !== null) {
    vec = true;
    inner = vecMatch[1]!;
  }
  return { option, vec, inner };
}

/** Terminal classification of a raw (possibly wrapped) type, C2 parity.
 * Round C4c-1: `usize` carries the `u64` tag (rmp-serde serializes a usize
 * exactly as a u64, pinned by the ActivityRow Session golden), and `f64` is
 * its own tag. */
function terminalTag(type: string): string | undefined {
  if (type === 'bool') return 'bool';
  if (type === 'String') return 'string';
  if (type === 'Vec<String>') return 'string-array';
  if (type === 'usize') return 'u64';
  if (type === 'f64') return 'f64';
  if (/^[ui](8|16|32|64)$/.test(type)) return type;
  return undefined;
}

/** Rust-level terminal membership of an unwrapped base type (C2 parity).
 * Round C4c-1: `usize` and `f64` are terminal; a fixed-size `[String; N]`
 * string array is terminal with a pinned length. This check stays
 * terminal-only (the alias table is NOT consulted here); since round C4gh
 * the plain-struct membership check explicitly admits ONLY the closed
 * `FieldPath` alias (see `MEMBER_TYPE_ALIASES`) under the C4gh
 * oracle-seeded struct gate. */
function baseIsTerminal(base: string): boolean {
  return (
    base === 'bool' ||
    base === 'String' ||
    base === 'Vec<u8>' ||
    base === 'Vec<String>' ||
    base === 'usize' ||
    base === 'f64' ||
    FIXED_STRING_ARRAY.test(base) ||
    // Round C4d: the fixed-length BYTE array terminal (`[u8; N]`, the
    // msgpack array-of-integers grammar pinned by the predecessor goldens).
    FIXED_BYTE_ARRAY.test(base) ||
    /^[ui](8|16|32|64)$/.test(base)
  );
}

/** Rust type name of a path-carrying type text (`crate::x::Y` → `Y`). */
function shortName(type: string): string {
  const at = type.lastIndexOf('::');
  return at === -1 ? type : type.slice(at + 2);
}

/**
 * Struct-member eligibility matching `memberTag` EXACTLY: terminals wrapped in
 * a generic `Vec` are NOT admissible (memberTag would reject the emitted row)
 * except the `Vec<String>` terminal (the `string-array` tag), a serde_bytes
 * `Vec<u8>` (the `bytes` tag — ONLY the exact `Vec<u8>` type; memberTag fails
 * `Option<Vec<u8>>` with or without the annotation, so it must fail here too)
 * and a `Vec` of a slice or adapter-owned type (an adapter-owned base type
 * resolves through the registry, never through a table). Round C4gh: the
 * closed `FieldPath` alias is admitted as a plain (non-`Vec`) member, exactly
 * where `memberTag` resolves it.
 */
function structMemberAdmissible(field: SnapshotField, slice: ReadonlySet<string>): boolean {
  const { vec, inner } = unwrap(field.type);
  const base = shortName(inner);
  // Round grammar: the pinned tuple-pair member is a terminal-per-element
  // `Vec` form (`u64-string`); see `memberTag`.
  if (field.type === TUPLE_PAIR_TYPE) return true;
  // Round C4hi: the exact `Vec<FieldPath>` alias-element form (the seeded
  // `GroupBy` widening; memberTag parity — see the mirror in
  // `adapter-mirror.ts`); round C4j2: the exact `Vec<Vec<String>>` form too.
  if (field.type === 'Vec<FieldPath>' || field.type === 'Vec<Vec<String>>') return true;
  // Round grammar: the exact double-option member only with its exact pinned
  // fact (memberTag parity; see the mirror in `adapter-mirror.ts`).
  if (
    field.type === DOUBLE_OPTION_TYPE &&
    (field.serde ?? []).some((fact) => fact.name === 'deserialize_with' && fact.value === 'deserialize_double_option')
  ) {
    return true;
  }
  if (!vec) {
    return (
      baseIsTerminal(base) ||
      Object.hasOwn(MEMBER_TYPE_ALIASES, base) ||
      slice.has(base) ||
      ADAPTER_ORACLE_SEEDS.has(base)
    );
  }
  if (base === 'u8') {
    return field.type === 'Vec<u8>' && (field.serde ?? []).some((fact) => fact.name === 'with' && fact.value === 'serde_bytes');
  }
  return base === 'String' || slice.has(base) || ADAPTER_ORACLE_SEEDS.has(base);
}

/**
 * The fixed-point slice selection over `snapshot.types` (see the module
 * doc). `SecretString` is seeded from its hand-written transparent oracle;
 * struct entries must be `impl: derived`, which keeps the hand-written
 * `ByteBuf` out of the slice.
 */
export function selectSliceTypes(snapshot: Snapshot): ReadonlySet<string> {
  const types = snapshot.types;
  const slice = new Set<string>(['SecretString']);
  let changed = true;
  while (changed) {
    changed = false;
    for (const name of Object.keys(types)) {
      if (slice.has(name)) continue;
      const entry = types[name]!;
      // Round C4a: an externally tagged enum whose enum-level metadata is only the
      // NAMED-form `tag` may be verdict `named`; its NUMERIC bytes come from the WireCodec
      // derive, so an oracle-seeded enum candidate bypasses the `indexed` gate.
      const extCandidate =
        entry.kind === 'enum' && entry.impl === 'derived' && EXT_ENUM_ORACLE_SEEDS.has(name);
      if (entry.verdict !== 'indexed' && !extCandidate) continue;
      if (entry.kind === 'enum') {
        const variants = entry.variants ?? [];
        // Round C4f audit fix: the all-unit branch is gated by the closed
        // `EXT_ENUM_BOX_MEMBER_SEEDS` completeness FIRST, so a seeded ext enum whose pinned
        // variants are missing, duplicated or unit-shaped never becomes an all-unit entry.
        if (variants.length > 0 && variants.every((variant) => variant.shape === 'unit') &&
            boxEnumSeedsComplete(name, variants)) {
          slice.add(name);
          changed = true;
        } else if (extCandidate && extEnumAdmissible(name, entry, slice)) {
          slice.add(name);
          changed = true;
        }
        continue;
      }
      if (entry.kind === 'newtype') {
        const fields = entry.fields ?? [];
        // Only TRANSPARENT newtypes over a terminal are eligible (the top-level
        // `serde` facts must carry the `transparent` attribute).
        if (!(entry.serde ?? []).some((fact) => fact.name === 'transparent')) continue;
        if (fields.length === 1 && terminalTag(fields[0]!.type) !== undefined) {
          slice.add(name);
          changed = true;
        }
        continue;
      }
      if (entry.kind === 'struct') {
        // The rule selects DERIVED plain structs only: a missing `impl` is
        // not proof of `#[derive(Serialize, Deserialize)]`, so require it.
        if (entry.impl !== 'derived') continue;
        const fields = entry.fields ?? [];
        if (fields.length === 0) continue;
        let ok = true;
        for (const field of fields) {
          for (const fact of field.serde ?? []) {
            if (fact.name === 'deserialize_with') {
              const pinnedDoubleOption =
                fact.value === 'deserialize_double_option' && field.type === DOUBLE_OPTION_TYPE;
              if (fact.name === 'deserialize_with' && fact.value !== 'deserialize_tx_isolation' && !pinnedDoubleOption && PINNED_DESERIALIZE_WITH[fact.value ?? ''] !== field.type) ok = false; // round C4j2: the closed decode-only validators are pinned byte rules (the fts_tokenizer fact additionally carries the decode value rule of payload.ts PINNED_VALUE_VALIDATORS)
            }
            // Round C4f: the closed base58 `RecordId` member forms (see the
            // seed doc) are pinned byte rules too.
            if (fact.name === 'with' &&
                !(fact.value === 'serde_bytes' && field.type === 'Vec<u8>') &&
                !fieldRidesBase58Member(field)) {
              ok = false;
            }
          }
          // `Vec<u8>` is terminal `bytes` ONLY under `with: serde_bytes`; an
          // unannotated `Vec<u8>` is not admissible.
          if (field.type === 'Vec<u8>' && !(field.serde ?? []).some((fact) => fact.name === 'with' && fact.value === 'serde_bytes')) {
            ok = false;
          }
          if (!ok) break;
          // Round C4c-2: an adapter-owned base type is membership-admissible
          // (it resolves through the registry, never through a table); round
          // C4gh: so is the closed `FieldPath` alias.
          if (structMemberAdmissible(field, slice)) continue;
          ok = false;
        }
        if (ok && structRidesDoubleOption(fields) && !DOUBLE_OPTION_STRUCT_SEEDS.has(name)) {
          continue;
        }
        if (ok && structRidesTuplePair(fields) && !TUPLE_PAIR_STRUCT_SEEDS.has(name)) {
          continue;
        }
        // Round C4f base58 gate (audit fix): a parent seeded in `BASE58_MEMBER_STRUCT_SEEDS`
        // ALWAYS invokes its exact map check, even with ZERO recognized base58 riders, so a
        // deleted or retyped seeded member fails closed instead of riding `STRUCT_ORACLE_SEEDS`.
        if (ok && (BASE58_MEMBER_STRUCT_SEEDS.has(name)
          ? !base58FieldSeedsMatch(name, fields)
          : structRidesBase58Member(fields))) {
          continue;
        }
        // Round C4c-1 oracle gate: a struct whose closure rides a widened
        // terminal or one of the round's own slice additions must be pinned
        // by a converted exact-byte oracle (`STRUCT_ORACLE_SEEDS`); an
        // unpinned one fails closed and stays out.
        if (ok && structNeedsOracleSeed(fields, slice) && !STRUCT_ORACLE_SEEDS.has(name)) {
          continue;
        }
        // Round C4c-2 adapter gate: an adapter-riding struct without its own
        // converted exact-byte oracle fails closed and stays out.
        if (ok && structRidesAdapterMembership(fields) && !ADAPTER_MEMBER_STRUCT_SEEDS.has(name)) {
          continue;
        }
        // Round C4hi MEMBER-LEVEL pair gate: a struct riding the exact `Vec<FieldPath>`
        // widening joins ONLY when every such member's `${typeName}.${field.wire}` pair is
        // seeded (`VEC_FIELD_PATH_MEMBER_SEEDS`, `GroupBy.fields`); renaming the wire evicts it.
        if (
          ok &&
          fields.some((field) => field.type === 'Vec<FieldPath>' || field.type === 'Vec<Vec<String>>') &&
          !fields.every(
            (field) =>
              (field.type !== 'Vec<FieldPath>' && field.type !== 'Vec<Vec<String>>') ||
              (field.type === 'Vec<FieldPath>' ? VEC_FIELD_PATH_MEMBER_SEEDS : VEC_VEC_STRING_MEMBER_SEEDS)
                .has(`${name}.${field.wire}`),
          )
        ) {
          continue;
        }
        if (ok) {
          slice.add(name);
          changed = true;
        }
      }
    }
  }
  return slice;
}

function fail(message: string): never {
  throw new Error(`wire dictionary nested tables: ${message}`);
}

/** True when `base` names a closed adapter-owned type (`ADAPTER_ORACLE_SEEDS`).
 * Exported for `generate-ids.ts`, which admits adapter-owned members at the
 * seeded root payload variants. */
export function isAdapterOwnedBase(base: string): boolean {
  return ADAPTER_ORACLE_SEEDS.has(base);
}

/**
 * Structural admissibility of an externally tagged enum candidate: derived
 * (checked by the caller), variants all `unit`, NEWTYPE or `struct`, and no
 * `flatten` representation at the enum level. Enum-level `tag`/`content`/
 * `untagged` metadata describes the NAMED form and does NOT exclude: only the `flatten`
 * representation changes the byte grammar at the enum level (the member-level
 * `with`/`deserialize_with` byte-changing rules are enforced by `memberTag`
 * below, and the derived requirement is checked by the caller — a
 * hand-written numeric serde stays out). A `flatten` on a struct-variant
 * MEMBER is equally excluded: it changes the member's wire grammar too. A
 * NEWTYPE variant must carry EXACTLY one member, classified by the same
 * `memberTag` (round C4c-1).
 */
function extEnumAdmissible(name: string, entry: SnapshotType, slice: ReadonlySet<string>): boolean {
  for (const fact of entry.serde ?? []) {
    // Only `flatten` changes the enum-level representation; `tag`/`content`/
    // `untagged` metadata describes the NAMED form and does not exclude.
    if (fact.name === 'flatten') {
      return false;
    }
  }
  const variants = entry.variants ?? [];
  if (variants.length === 0) return false;
  // Round C4f item 3 audit hardening (enum completeness): every `EXT_ENUM_BOX_MEMBER_SEEDS`
  // key of THIS enum must have exactly one struct-shape variant; a missing, duplicated
  // or mutated seeded arithmetic variant fails closed.
  if (!boxEnumSeedsComplete(name, variants)) return false;
  return variants.every((variant) => {
    if (variant.shape === 'unit') return true;
    if (variant.shape !== 'struct' && variant.shape !== 'newtype') return false;
    const fields = variant.fields ?? [];
    if (fields.length === 0) return false;
    try {
      // Zero-trust completeness: a seeded variant carries the EXACT complete member
      // set (one field per pinned wire, exact raw type, no other members); a deleted,
      // duplicated, renamed or extra member fails closed.
      const seedKey = `${name}::${variant.wire}`;
      const boxSeeds = EXT_ENUM_BOX_MEMBER_SEEDS[seedKey];
      if (boxSeeds !== undefined) {
        const seedWires = Object.keys(boxSeeds);
        if (fields.length !== seedWires.length) return false;
        for (const wire of seedWires) {
          const matches = fields.filter((field) => field.wire === wire);
          if (matches.length !== 1 || matches[0]!.type !== boxSeeds[wire]) return false;
        }
      }
      for (const field of fields) {
        for (const fact of field.serde ?? []) {
          if (fact.name === 'flatten') return false;
        }
        memberTag(field, slice);
        // Round grammar fail-closed enum gate: a variant member riding a widened member
        // form (double-option, tuple-pair, round C4f base58 `RecordId`, or the recursive
        // `Box<SelectExpr>`) joins ONLY through the closed enum+variant seed set
        // (`EXT_ENUM_VARIANT_FORM_SEEDS`; the Box member: the EXACT `EXT_ENUM_BOX_MEMBER_SEEDS`
        // map, the pinned wire and raw type only; any other `Box<...>` fails closed).
        const ridesDoubleOption =
          field.type === DOUBLE_OPTION_TYPE &&
          (field.serde ?? []).some((fact) => fact.name === 'deserialize_with' && fact.value === 'deserialize_double_option');
        if (field.type === 'Box<SelectExpr>') {
          if (boxSeeds === undefined || boxSeeds[field.wire] !== field.type) return false;
        } else if (boxSeeds !== undefined) {
          return false;
        } else if ((ridesDoubleOption || field.type === TUPLE_PAIR_TYPE || fieldRidesBase58Member(field))
          && !EXT_ENUM_VARIANT_FORM_SEEDS.has(seedKey)) {
          return false;
        }
        // Round C4hi fail-closed enum gate: a variant member riding the exact
        // `Vec<FieldPath>` widening joins ONLY through its own owner/member pair seed
        // `${enumName}::${variant.wire}.${field.wire}` in `VEC_FIELD_PATH_MEMBER_SEEDS`
        // (none exists today, so every such member is rejected; fail closed).
        if (
          field.type === 'Vec<FieldPath>' &&
          !VEC_FIELD_PATH_MEMBER_SEEDS.has(`${name}::${variant.wire}.${field.wire}`)
        ) {
          return false;
        }
      }
      return true;
    } catch {
      return false;
    }
  });
}

/** Serde facts as emitted `[name]` / `[name, value]` pairs text. */
function serdePairsText(facts: readonly SnapshotSerdeFact[]): string {
  const parts = facts.map((fact) =>
    fact.value === undefined ? `['${fact.name}']` : `['${fact.name}', '${fact.value}']`,
  );
  return `[${parts.join(', ')}]`;
}

/** The pinned default value literal of a field, or `undefined`. */
export function defaultLiteral(field: SnapshotField): string | undefined {
  const facts = field.serde ?? [];
  const defaultFact = facts.find((fact) => fact.name === 'default');
  if (defaultFact === undefined) return undefined;
  if (defaultFact.value !== undefined) {
    const pinned = DEFAULT_FNS[defaultFact.value];
    if (pinned === undefined) {
      fail(`unpinnable default fn ${defaultFact.value} on field "${field.wire}"`);
    }
    return pinned;
  }
  const { option, vec, inner } = unwrap(field.type);
  if (option) return 'null';
  if (vec) return '[]';
  const base = shortName(inner);
  if (base === 'bool') return 'false';
  if (base === 'usize') return '0';
  if (/^[ui](8|16|32|64)$/.test(base)) return '0';
  if (base === 'String') return "''";
  const enumDefault = ENUM_DEFAULTS[base];
  if (enumDefault !== undefined) return enumDefault;
  fail(`unpinnable bare default on field "${field.wire}" of type ${field.type}`);
}

/**
 * The `(option, vec, tag)` of one member: a terminal tag, a `Vec` terminal
 * tag, or a slice type name; every `skip_serializing_if` / `with` /
 * `deserialize_with` fact must be one of the pinned byte rules.
 */
export function memberTag(field: SnapshotField, slice: ReadonlySet<string>): { option: boolean; vec: boolean; tag: string; len?: number; double?: true } {
  for (const fact of field.serde ?? []) {
    if (fact.name === 'skip_serializing_if' && (fact.value === undefined || !SKIP_VALUES.has(fact.value))) {
      fail(`unpinnable skip_serializing_if on field "${field.wire}"`);
    }
    // Round grammar: the pinned double-option rule (`deserialize_double_option`
    // on the exact `Option<Option<u64>>`) is a pinned byte rule.
    const pinnedDoubleOption =
      fact.value === 'deserialize_double_option' && field.type === DOUBLE_OPTION_TYPE;
    if (fact.name === 'deserialize_with' && fact.value !== 'deserialize_tx_isolation' && !pinnedDoubleOption && PINNED_DESERIALIZE_WITH[fact.value ?? ''] !== field.type) { // round C4j2: the closed decode-only validators are pinned byte rules (the fts_tokenizer fact additionally carries the decode value rule of payload.ts PINNED_VALUE_VALIDATORS)
      fail(`deserialize_with on nested field "${field.wire}"`);
    }
    if (fact.name === 'with' &&
        !(fact.value === 'serde_bytes' && field.type === 'Vec<u8>') &&
        // Round C4c-2 continuation: the pinned `record_id_wire` codec on the
        // `RecordId` member (db_message.rs lines 385, 404-420 — fixed 16-byte
        // bin) is a pinned byte rule too.
        !(fact.value === 'record_id_wire' && shortName(field.type) === 'RecordId') &&
        // Round C4f: the closed base58 `RecordId` member forms (`BASE58_MEMBER_FIELD_SEEDS`
        // in `./nested-seeds.ts`) are pinned byte rules too (`scalars/record_id_string.rs`).
        // The WHOLE field must be an exact single-fact rider: a duplicated or extra `with`
        // fact fails even when a valid first fact is present.
        !fieldRidesBase58Member(field)) {
      fail(`unsupported with on field "${field.wire}"`);
    }
  }
  let type = field.type;
  let option = false;
  const optionMatch = /^Option<(.+)>$/.exec(type);
  if (optionMatch !== null) {
    option = true;
    type = optionMatch[1]!;
  }
  // Round grammar: the pinned double-option member keeps the `option` flag
  // and adds `double: true` (three wire states, see DOUBLE_OPTION_STRUCT_SEEDS).
  if (field.type === DOUBLE_OPTION_TYPE && (field.serde ?? []).some((fact) => fact.name === 'deserialize_with' && fact.value === 'deserialize_double_option')) {
    return { option: true, vec: false, tag: 'u64', double: true };
  }
  const terminal = terminalTag(type);
  if (terminal !== undefined) return { option, vec: false, tag: terminal };
  // Round C4c-1: a fixed-size `[String; N]` member is the `string-array`
  // tag with the pinned length (ResourceRef Store/Table, oracle above).
  const fixed = FIXED_STRING_ARRAY.exec(type);
  if (fixed !== null) {
    return { option, vec: false, tag: 'string-array', len: Number(fixed[1]) };
  }
  // Round C4d: a fixed-size BYTE array member is the `byte-array` tag with
  // the pinned length (the `SchemaMigrationPredecessor` checksum, oracle
  // above). The wire form is an ARRAY of N unsigned integers, never a bin.
  const fixedBytes = FIXED_BYTE_ARRAY.exec(type);
  if (fixedBytes !== null) {
    return { option, vec: false, tag: 'byte-array', len: Number(fixedBytes[1]) };
  }
  // Round C4hi: the closed `Vec<FieldPath>` widening (the ALIAS element form of the
  // `string-array` terminal: a msgpack array of string arrays), admitted ONLY as the
  // exact type text for the pair-seeded members (`VEC_FIELD_PATH_MEMBER_SEEDS`;
  if (type === 'Vec<FieldPath>' || type === 'Vec<Vec<String>>') {
    return { option, vec: true, tag: 'string-array' };
  }
  // Round C4f: the closed base58 `RecordId` member form — the wire value is
  // a msgpack STRING of the canonical base58btc text (see the seed doc); the
  // named-form TS value is the base58 string itself. The `Option<RecordId>`
  // form keeps the `option` flag (None = nil, like every option member).
  if (fieldRidesBase58Member(field)) {
    return { option, vec: false, tag: 'record-id-base58' };
  }
  if (type === 'Vec<u8>') {
    // `bytes` is the serde_bytes bin form: an unannotated `Vec<u8>` is not
    // admissible.
    if (!(field.serde ?? []).some((fact) => fact.name === 'with' && fact.value === 'serde_bytes')) {
      fail(`unannotated Vec<u8> on field "${field.wire}"`);
    }
    return { option, vec: false, tag: 'bytes' };
  }
  const vecMatch = /^Vec<(.+)>$/.exec(type);
  if (vecMatch !== null) {
    // Round grammar: the pinned tuple-pair member is the `u64-string`
    // terminal tag carried as a `Vec` (an array of 2-element arrays).
    if (field.type === TUPLE_PAIR_TYPE) {
      return { option, vec: true, tag: 'u64-string' };
    }
    const base = shortName(vecMatch[1]!);
    // Round C4c-2: Option/Vec wrappers are transparent — a Vec of an
    // adapter-owned type resolves through the registry exactly like the
    // plain/Option member below, so it is admitted with `vec: true`.
    if (!slice.has(base) && !ADAPTER_ORACLE_SEEDS.has(base)) {
      fail(`Vec element outside the slice on field "${field.wire}"`);
    }
    return { option, vec: true, tag: base };
  }
  // Round C4c-1: the closed alias table (see `MEMBER_TYPE_ALIASES`).
  const base = shortName(type);
  // Own keys only: a type named `constructor`/`toString` must not resolve to an
  // inherited `Object.prototype` member.
  const alias = Object.hasOwn(MEMBER_TYPE_ALIASES, base) ? MEMBER_TYPE_ALIASES[base] : undefined;
  if (alias !== undefined) return { option, vec: false, tag: alias };
  // Round C4f item 3: the EXACT recursive member of the `SelectExpr` Add/Sub/Mul/Div
  // struct variants (`select_expr_tests.rs` lines 58-113), checked on the RAW member
  // type text (`Option<Box<SelectExpr>>` falls through to the fail-closed check below);
  // never a general `Box`. The recursion is bounded by `SLICE_DEPTH_BUDGET`.
  if (field.type === 'Box<SelectExpr>') return { option: false, vec: false, tag: 'SelectExpr' };
  // Round C4c-2: an adapter-owned member resolves through the registry; the
  // emitted row carries the type name as the tag.
  if (ADAPTER_ORACLE_SEEDS.has(base)) return { option, vec: false, tag: base };
  if (!slice.has(base)) fail(`member outside the slice on field "${field.wire}"`);
  return { option, vec: false, tag: base };
}

/** One emitted member row of a struct table. */
function memberRowText(index: number, field: SnapshotField, tag: string, option: boolean, vec: boolean, len?: number, double?: true): string {
  const parts = [
    `index: ${index}`,
    `wire: '${field.wire}'`,
    `type: '${tag}'`,
  ];
  if (len !== undefined) parts.push(`len: ${len}`);
  parts.push(`option: ${option ? 'true' : 'false'}`);
  if (double === true) parts.push('double: true');
  if (vec) parts.push('vec: true');
  // A double-option member's Rust default is the OUTER `None` — the key is
  // ABSENT in the named form — so no `dv` is emitted for it.
  const dv = double === true ? undefined : defaultLiteral(field);
  if (dv !== undefined) parts.push(`dv: ${dv}`);
  parts.push(`serde: ${serdePairsText(field.serde ?? [])}`);
  return `Object.freeze({ ${parts.join(', ')} })`;
}

/** Header of the generated module (must match the committed file). */
const MODULE_HEADER = `/**
 * GENERATED FILE - do not edit by hand.
 *
 * The nested slice tables of the wire dictionary (rounds C3, C4a, C4c-1,
 * C4c-2 and C4gh): for every type the selection rule selects (plain unit
 * enums, externally tagged enums with unit, NEWTYPE and struct variants,
 * transparent newtypes over a terminal, derived plain structs whose members
 * are terminal, adapter-owned, \`Option\`/\`Vec\` of those or another slice type),
 * the ordered
 * unit-variant table (\`SLICE_ENUMS\`, declaration order), the ordered
 * variant table of the externally tagged enums (\`SLICE_EXT_ENUMS\`, with the
 * \`deny_unknown_fields\` flag, per-variant \`newtype\` flags and
 * per-struct/newtype-variant member tables), the inner terminal tag of a
 * transparent newtype (\`SLICE_NEWTYPES\`), the member table of a plain
 * struct in declaration order (\`SLICE_STRUCTS\`, with the
 * \`deny_unknown_fields\` flag) and the closed family of the adapter-owned
 * types with their adapter module names and snapshot member counts
 * (\`SLICE_ADAPTERS\`; data only — the runtime registry lives in
 * \`wire-dict/adapters/registry.ts\`). Round C4gh additionally marks the
 * externally tagged enums of the PLAIN-Serde family with the \`plain\`
 * metadata flag (an unknown UNSIGNED variant identifier classifies as
 * \`decode\` there, not \`invalid-identifier\`). Regenerated by the pure function
 * \`generateNestedTables\` in \`./generate-nested.ts\` from the snapshot
 * \`docs/guide-docs/client-server-protocol-spec/wire-dictionary.json\`; the
 * drift test \`ids/__tests__/ids-drift.test.ts\` regenerates this text and
 * asserts equality with the committed file.
 */
`;

/**
 * Validate the parsed snapshot and return the exact text of the generated
 * nested slice module `nested.gen.ts` (LF endings, two-space indent, single
 * quotes, trailing newline).
 */
export function generateNestedTables(snapshot: unknown): string {
  if (typeof snapshot !== 'object' || snapshot === null) {
    fail('snapshot must be an object');
  }
  const slice = selectSliceTypes(snapshot as Snapshot);
  const types = (snapshot as Snapshot).types;
  const out: string[] = [MODULE_HEADER, '\n'];
  out.push('export const SLICE_ENUMS = Object.freeze({\n');
  for (const name of Object.keys(types)) {
    // ALL-UNIT enums only: a mixed unit/struct enum belongs in `SLICE_EXT_ENUMS`
    // below (emitting it here would route it to the numeric unit-variant codec in
    // `root/nested.ts`, which checks `ENUMS` before `EXT_ENUMS`).
    if (!slice.has(name) || types[name]!.kind !== 'enum') continue;
    const variants = types[name]!.variants ?? [];
    if (!(variants.length > 0 && variants.every((variant) => variant.shape === 'unit'))) continue;
    const wires = variants.map((variant) => `'${variant.wire}'`).join(', ');
    out.push(`  '${name}': Object.freeze([${wires}]),\n`);
  }
  out.push('});\n\n');
  out.push('export const SLICE_EXT_ENUMS = Object.freeze({\n');
  for (const name of Object.keys(types)) {
    // The externally tagged table is exactly the MIXED-shape enum selection:
    // every slice enum that is not all-unit (the all-unit enums were already
    // emitted into `SLICE_ENUMS` above, so no enum is classified twice).
    if (!slice.has(name) || types[name]!.kind !== 'enum') continue;
    const entry = types[name]!;
    const variants = entry.variants ?? [];
    if (variants.length > 0 && variants.every((variant) => variant.shape === 'unit')) continue;
    const deny = (entry.serde ?? []).some((fact) => fact.name === 'deny_unknown_fields');
    out.push(`  '${name}': Object.freeze({\n`);
    out.push(`    deny: ${deny ? 'true' : 'false'},\n`);
    // Round C4gh: plain-Serde enums carry the `plain` flag — an unknown
    // UNSIGNED variant identifier is `decode` there, not `invalid-identifier`.
    if (PLAIN_SERDE_EXT_ENUMS.has(name)) out.push('    plain: true,\n');
    out.push('    variants: Object.freeze([\n');
    variants.forEach((variant, index) => {
      if (variant.shape === 'unit') {
        out.push(`      Object.freeze({ index: ${index}, wire: '${variant.wire}', unit: true, fields: Object.freeze([]) }),\n`);
        return;
      }
      // Round C4c-1: a NEWTYPE variant is one entry in the one-entry-map
      // form `{id: payload}` whose payload is the single inner value; the
      // row carries `newtype: true` and EXACTLY one member.
      if (variant.shape === 'newtype') {
        const inner = variant.fields ?? [];
        if (inner.length !== 1) fail(`newtype variant "${variant.wire}" of ${name} must carry exactly one member`);
        const field = inner[0]!;
        const { option, vec, tag, len, double } = memberTag(field, slice);
        const row = memberRowText(0, field, tag, option, vec, len, double);
        if (C4GH_COMPACT_NAMES.has(name)) {
          out.push(`      Object.freeze({ index: ${index}, wire: '${variant.wire}', unit: false, newtype: true, fields: Object.freeze([${row}]) }),\n`);
        } else {
          out.push(`      Object.freeze({ index: ${index}, wire: '${variant.wire}', unit: false, newtype: true, fields: Object.freeze([\n`);
          out.push(`        ${row},\n`);
          out.push('      ]) }),\n');
        }
        return;
      }
      const rows = (variant.fields ?? []).map((field, fieldIndex) => {
        const { option, vec, tag, len, double } = memberTag(field, slice);
        return memberRowText(fieldIndex, field, tag, option, vec, len, double);
      });
      if (C4GH_COMPACT_NAMES.has(name)) {
        out.push(`      Object.freeze({ index: ${index}, wire: '${variant.wire}', unit: false, fields: Object.freeze([${rows.join(', ')}]) }),\n`);
        return;
      }
      out.push(`      Object.freeze({ index: ${index}, wire: '${variant.wire}', unit: false, fields: Object.freeze([\n`);
      rows.forEach((row) => {
        out.push(`        ${row},\n`);
      });
      out.push('      ]) }),\n');
    });
    out.push('    ]),\n');
    out.push('  }),\n');
  }
  out.push('});\n\n');
  out.push('export const SLICE_NEWTYPES = Object.freeze({\n');
  for (const name of Object.keys(types)) {
    if (!slice.has(name) || types[name]!.kind !== 'newtype') continue;
    const inner = (types[name]!.fields ?? [])[0]!.type;
    const tag = terminalTag(inner);
    if (tag === undefined) fail(`newtype ${name} inner type is not terminal`);
    out.push(`  '${name}': '${tag}',\n`);
  }
  out.push('});\n\n');
  out.push('export const SLICE_STRUCTS = Object.freeze({\n');
  for (const name of Object.keys(types)) {
    if (!slice.has(name) || types[name]!.kind !== 'struct') continue;
    const entry = types[name]!;
    const deny = (entry.serde ?? []).some((fact) => fact.name === 'deny_unknown_fields');
    const structRows = (entry.fields ?? []).map((field, index) => {
      const { option, vec, tag, len, double } = memberTag(field, slice);
      return memberRowText(index, field, tag, option, vec, len, double);
    });
    if (C4GH_COMPACT_NAMES.has(name)) {
      out.push(`  '${name}': Object.freeze({ deny: ${deny ? 'true' : 'false'}, fields: Object.freeze([${structRows.join(', ')}]) }),\n`);
      continue;
    }
    out.push(`  '${name}': Object.freeze({\n`);
    out.push(`    deny: ${deny ? 'true' : 'false'},\n`);
    out.push('    fields: Object.freeze([\n');
    structRows.forEach((row) => {
      out.push(`      ${row},\n`);
    });
    out.push('    ]),\n');
    out.push('  }),\n');
  }
  out.push('});\n\n');
  // Round C4c-2: the closed adapter-owned family. Each seed must exist in
  // the snapshot with `impl: hand_written`; the row is derived from the
  // snapshot (member count), not hard-coded, so a mutated snapshot drifts
  // the generated text (see the drift controls).
  out.push('export const SLICE_ADAPTERS = Object.freeze({\n');
  for (const name of ADAPTER_ORACLE_SEEDS) {
    if (!Object.hasOwn(types, name)) fail(`adapter-owned type ${name} is missing from the snapshot`);
  }
  for (const name of Object.keys(types)) {
    if (!ADAPTER_ORACLE_SEEDS.has(name)) continue;
    const entry = types[name]!;
    if (entry.impl !== 'hand_written') fail(`adapter-owned type ${name} is not impl: hand_written`);
    const members = (entry.fields ?? []).length;
    // Own keys only: the mapping is a closed literal, never a prototype
    // inherited member.
    const moduleName = Object.hasOwn(ADAPTER_MODULE_NAMES, name)
      ? ADAPTER_MODULE_NAMES[name]
      : undefined;
    if (moduleName === undefined) {
      fail(`adapter-owned type ${name} has no pinned adapter module name`);
    }
    out.push(`  '${name}': Object.freeze({ adapter: '${moduleName}', members: ${members} }),\n`);
  }
  out.push('});\n');
  return out.join('');
}
