/**
 * The independent fixed-point mirror of `sliceSelection` (round C4c-2 shape)
 * and the closed adapter/module-name seed mirrors it reads, shared by
 * `nested-adapters.test.ts`. Every list here is independently pinned — a
 * mirror that disagrees with `../generate-nested.ts` is how a previous round
 * broke CI — and the snapshot load happens once, here.
 */
import { readFileSync } from 'node:fs';

/** The part of the snapshot the mirror reads. */
export interface SnapshotType {
  readonly kind?: string;
  readonly verdict?: string;
  readonly impl?: string;
  readonly serde?: readonly { readonly name: string; readonly value?: string }[];
  readonly variants?: readonly {
    readonly wire: string;
    readonly shape: string;
    readonly fields?: readonly { readonly wire: string; readonly type: string; readonly serde?: readonly { readonly name: string; readonly value?: string }[] }[];
  }[];
  readonly fields?: readonly { readonly wire: string; readonly type: string; readonly serde?: readonly { readonly name: string; readonly value?: string }[] }[];
}

export interface Snapshot {
  readonly types: Record<string, SnapshotType>;
}

// Same path as `ids-drift.test.ts`, which lives in this directory.
const snapshotUrl = new URL(
  '../../../../../../../../../docs/guide-docs/client-server-protocol-spec/wire-dictionary.json',
  import.meta.url,
);

export const snapshot = JSON.parse(readFileSync(snapshotUrl, 'utf8')) as Snapshot;

/** The closed, independently pinned adapter and module-name mirror. */
export const ADAPTER_MODULE_NAMES: Readonly<Record<string, string>> = {
  DurabilityOverride: 'durability-override',
  TableRef: 'table-ref',
  TransactionInfo: 'transaction-info',
  // Round C4c-2 continuation: the `record_id_wire` fixed 16-byte bin form.
  RecordId: 'record-id',
  // Round C4e: the Filter component adapters (mirror of `ADAPTER_MODULE_NAMES`
  // in `../nested-seeds.ts`).
  Filter: 'filter',
  FilterValue: 'filter-value',
  // Round C4d: the three hand-written admin request adapters
  // (`adapters/impl/c4d/requests.ts`), pinned by the converted oracles under
  // `converted/admin_side/requests/`.
  ListActivityReq: 'list-activity-req',
  ListShapeStatsReq: 'list-shape-stats-req',
  ResetShapeStatsReq: 'reset-shape-stats-req',
  // Round C4hi: the raw-bin `ByteBuf` adapter (mirror of `ADAPTER_MODULE_NAMES`).
  ByteBuf: 'byte-buf',
};
export const ADAPTER_ORACLE_SEEDS: ReadonlySet<string> = new Set(Object.keys(ADAPTER_MODULE_NAMES));
// Round C4hi: the six adapter-riding plain structs (mirror of
// `ADAPTER_MEMBER_STRUCT_SEEDS` in `../nested-seeds.ts`).
export const ADAPTER_MEMBER_STRUCT_SEEDS: ReadonlySet<string> = new Set([
  'DeleteOp', 'CallOp', 'SubscriptionSource', 'GroupBy', 'CreateRepoOp', 'AlterRepoOp',
]);
// Round C4hi MEMBER-LEVEL pair gate (independent mirror of
// `VEC_FIELD_PATH_MEMBER_SEEDS` in `../nested-seeds.ts`): exact
// `${typeName}.${field.wire}` pairs whose membership rides the exact
// `Vec<FieldPath>` widening, on TOP of `STRUCT_ORACLE_SEEDS` and the
// adapter-member gate (`group_by_tests.rs` 17, 21, 26-29, 94-96).
export const VEC_FIELD_PATH_MEMBER_SEEDS: ReadonlySet<string> = new Set(['GroupBy.fields']);

/** Round C4d INDEPENDENT root-qualified enum-payload seed mirror (must mirror
 * `ROOT_ENUM_PAYLOAD_SEEDS` in `../nested-seeds.ts`): keys are `<root>:<wire>`
 * because the same-named `repl` variant exists on BOTH roots; only the
 * `DbRequest` one joins the `<ROOT>_PAYLOAD_ENUMS` table. */
export const ROOT_ENUM_PAYLOAD_SEEDS_MIRROR: ReadonlySet<string> = new Set(['DbRequest:repl']);

/**
 * Mirror of the generator's `payloadEnumType` inner-type gate (round C4d):
 * the seeded NEWTYPE variant `<root>:${wire}` is an enum payload ONLY when
 * its inner type is a slice EXTERNALLY TAGGED enum (no enum-level
 * `flatten`) with at least one non-unit variant — an already-selected
 * ALL-UNIT enum is never admitted; the key stays the exact root-qualified
 * `${root}:${wire}` (mirror of `ROOT_ENUM_PAYLOAD_SEEDS` in
 * `../nested-seeds.ts`).
 */
export function payloadEnumInnerAdmissible(
  root: string,
  wire: string,
  inner: string,
  slice: ReadonlySet<string>,
): boolean {
  if (!ROOT_ENUM_PAYLOAD_SEEDS_MIRROR.has(`${root}:${wire}`)) return false;
  if (!EXT_ENUM_ORACLE_SEEDS.has(inner) || !slice.has(inner)) return false;
  const entry = snapshot.types[inner];
  if (entry === undefined || entry.kind !== 'enum') return false;
  if ((entry.serde ?? []).some((fact) => fact.name === 'flatten')) return false;
  return (entry.variants ?? []).some((variant) => variant.shape !== 'unit');
}

/** Strip one `Option`/`Vec` wrapper. */
function unwrapBase(type: string): string {
  const option = /^Option<(.+)>$/.exec(type);
  let inner = option !== null ? option[1]! : type;
  const vec = /^Vec<(.+)>$/.exec(inner);
  if (vec !== null) {
    inner = vec[1]!;
  }
  return inner;
}

/** Short name of a path-carrying type text. */
function shortName(type: string): string {
  const at = type.lastIndexOf('::');
  return at === -1 ? type : type.slice(at + 2);
}

/** Rust-level terminal membership (C2/C4c-1 parity mirror). */
function baseIsTerminal(base: string): boolean {
  return (
    base === 'bool' ||
    base === 'String' ||
    base === 'Vec<u8>' ||
    base === 'Vec<String>' ||
    base === 'usize' ||
    base === 'f64' ||
    /^\[String; \d+\]$/.test(base) ||
    /^\[u8; \d+\]$/.test(base) || // round C4d: the fixed byte-array terminal
    /^[ui](8|16|32|64)$/.test(base)
  );
}

function newtypeTerminal(type: string): boolean {
  // Round C4d review fix: a `[u8; N]` inner type is NOT a newtype terminal —
  // the generator's `terminalTag` has no byte-array tag (byte arrays are a
  // MEMBER grammar only, `memberTag`), so the mirror excludes it here too.
  return type !== 'Vec<u8>' && !/^\[String; \d+\]$/.test(type) && !/^\[u8; \d+\]$/.test(type) && baseIsTerminal(type);
}

/** Independent fixed-point mirror of `sliceSelection` (C4c-2 shape); member eligibility mirrors `memberTag`. */
export function sliceSelection(
  input: Snapshot = snapshot,
  adapterStructSeeds: ReadonlySet<string> = ADAPTER_MEMBER_STRUCT_SEEDS,
): ReadonlySet<string> {
  const slice = new Set<string>(['SecretString']);
  let changed = true;
  while (changed) {
    changed = false;
    for (const name of Object.keys(input.types)) {
      const entry = input.types[name]!;
      if (slice.has(name)) continue;
      const extCandidate =
        entry.kind === 'enum' && entry.impl === 'derived' && EXT_ENUM_ORACLE_SEEDS.has(name);
      if (entry.verdict !== 'indexed' && !extCandidate) continue;
      if (entry.kind === 'enum') {
        const variants = entry.variants ?? [];
        if (variants.length > 0 && variants.every((variant) => variant.shape === 'unit')) {
          slice.add(name);
          changed = true;
        } else if (extCandidate && extEnumAdmissible(name, entry, slice)) {
          slice.add(name);
          changed = true;
        }
      } else if (entry.kind === 'newtype') {
        const fields = entry.fields ?? [];
        if (!(entry.serde ?? []).some((fact) => fact.name === 'transparent')) continue;
        if (fields.length === 1 && newtypeTerminal(fields[0]!.type)) {
          slice.add(name);
          changed = true;
        }
      } else if (entry.kind === 'struct') {
        if (entry.impl !== 'derived') continue;
        const fields = entry.fields ?? [];
        if (fields.length === 0) continue;
        const pinnedBytes = fields.every((field) => {
          const facts = field.serde ?? [];
          return (
            facts.every(
              (fact) =>
                // Round grammar: each `deserialize_with` fact is checked on
                // its OWN value — no unpinned extra deserializer rides a
                // pinned double-option fact.
                (fact.name !== 'deserialize_with' ||
                  fact.value === 'deserialize_tx_isolation' ||
                  (fact.value === 'deserialize_double_option' && field.type === 'Option<Option<u64>>')) &&
                (fact.name !== 'with' || (fact.value === 'serde_bytes' && field.type === 'Vec<u8>')),
            ) &&
            (field.type !== 'Vec<u8>' || facts.some((fact) => fact.name === 'with' && fact.value === 'serde_bytes'))
          );
        });
        const allIn =
          pinnedBytes &&
          fields.every((field) => structMemberAdmissible(field, slice)) &&
          // Admissible without adapters keeps the C4c-1 gate; an adapter-riding struct needs its seed.
          (!structNeedsC4C1Seed(fields, slice) || STRUCT_ORACLE_SEEDS.has(name)) &&
          (!structRidesAdapterMembership(fields) || adapterStructSeeds.has(name)) &&
          // Round grammar: the two new member forms are seeded closures.
          (!structRidesDoubleOption(fields) || DOUBLE_OPTION_STRUCT_SEEDS.has(name)) &&
          (!structRidesTuplePair(fields) || TUPLE_PAIR_STRUCT_SEEDS.has(name)) &&
          // Round C4hi MEMBER-LEVEL pair gate (mirror of `../generate-nested.ts`):
          // every exact `Vec<FieldPath>` member must be pair-seeded.
          fields.every(
            (field) =>
              field.type !== 'Vec<FieldPath>' ||
              VEC_FIELD_PATH_MEMBER_SEEDS.has(`${name}.${field.wire}`),
          );
        if (allIn) {
          slice.add(name);
          changed = true;
        }
      }
    }
  }
  return slice;
}

/** The C4c-1 widened-fact mirror of `structNeedsOracleSeed` (round grammar:
 * the two new member forms and the `BufferConfigPatch` addition are widened
 * facts too). */
function structNeedsC4C1Seed(fields: readonly { readonly type: string; readonly serde?: readonly { readonly name: string; readonly value?: string }[] }[], slice: ReadonlySet<string>): boolean {
  return fields.some((field) => {
    const base = shortName(unwrapBase(field.type));
    if (base === 'usize' || base === 'f64' || /^\[String; \d+\]$/.test(base) || /^\[u8; \d+\]$/.test(base)) return true;
    // Round C4gh: the `FieldPath` alias admission is a widened fact too.
    if (base === 'FieldPath') return true;
    if (structRidesDoubleOption([field]) || structRidesTuplePair([field])) return true; // round grammar
    if (C4C1_SLICE_ADDITIONS.has(base) && slice.has(base)) return true;
    if (C4GH_SLICE_ADDITIONS.has(base) && slice.has(base)) return true;
    return GRAMMAR_SLICE_ADDITIONS.has(base) && slice.has(base);
  });
}

/** Round grammar gates (mirror of `generate-nested.ts`): the seeded double-option and tuple-pair member forms. */
function structRidesDoubleOption(fields: readonly { readonly type: string; readonly serde?: readonly { readonly name: string; readonly value?: string }[] }[]): boolean {
  return fields.some(
    (field) =>
      field.type === 'Option<Option<u64>>' &&
      (field.serde ?? []).some((fact) => fact.name === 'deserialize_with' && fact.value === 'deserialize_double_option'),
  );
}

function structRidesTuplePair(fields: readonly { readonly type: string }[]): boolean {
  return fields.some((field) => field.type === 'Vec<(u64, String)>');
}

/** The C4c-2 widened-fact mirror of `structRidesAdapterMembership`. */
function structRidesAdapterMembership(fields: readonly { readonly type: string }[]): boolean {
  return fields.some((field) => ADAPTER_ORACLE_SEEDS.has(shortName(unwrapBase(field.type))));
}

/** Mirror of the generator's `structMemberAdmissible` (memberTag parity). */
export function structMemberAdmissible(
  field: { readonly type: string; readonly serde?: readonly { readonly name: string; readonly value?: string }[] }, slice: ReadonlySet<string>,
): boolean {
  const inner = /^Option<(.+)>$/.exec(field.type)?.[1] ?? field.type;
  const vecMatch = /^Vec<(.+)>$/.exec(inner);
  // Round grammar: the pinned tuple-pair member is a terminal-per-element form;
  // the double-option member only with its exact pinned fact (memberTag parity).
  if (field.type === 'Vec<(u64, String)>') return true;
  if (
    field.type === 'Option<Option<u64>>' &&
    (field.serde ?? []).some((fact) => fact.name === 'deserialize_with' && fact.value === 'deserialize_double_option')
  ) {
    return true;
  }
  const base = shortName(vecMatch === null ? unwrapBase(field.type) : vecMatch[1]!);
  if (vecMatch === null) {
    // Round C4gh: the closed `FieldPath` alias is a plain (non-`Vec`) member.
    return baseIsTerminal(base) || base === 'FieldPath' || slice.has(base) || ADAPTER_ORACLE_SEEDS.has(base);
  }
  if (base === 'u8') {
    return field.type === 'Vec<u8>' && (field.serde ?? []).some((fact) => fact.name === 'with' && fact.value === 'serde_bytes');
  }
  // Round C4hi: the exact `Vec<FieldPath>` alias-element form (the seeded
  // `GroupBy` widening; memberTag parity).
  if (field.type === 'Vec<FieldPath>') return true;
  return base === 'String' || slice.has(base) || ADAPTER_ORACLE_SEEDS.has(base);
}

/** The closed C4a/C4c-1 externals mirror of `EXT_ENUM_ORACLE_SEEDS`. */
const EXT_ENUM_ORACLE_SEEDS: ReadonlySet<string> = new Set([
  'VisibilityWait',
  'VisibilityState',
  'ListOp',
  'GroupRef',
  'ActivityRow',
  'ResourceRef',
  'SelectExprValue',
  'AggregateField',
  'NumDto',
  // Round C4gh (mirror of `EXT_ENUM_ORACLE_SEEDS` in `../nested-seeds.ts`).
  'At',
  'DdlOpKind',
  'DdlOpState',
  'PurgeScope',
  'SubAction',
  // Round C4d mirror: `admin_side/repl_request_tests.rs` pins the bytes.
  'ReplRequest',
]);

const C4C1_SLICE_ADDITIONS: ReadonlySet<string> = new Set([
  'ActivityRow', 'ResourceRef', 'SelectExprValue', 'AggregateField',
  'NumDto', 'BatchLimits', 'BufferConfigDto', 'SetBufferConfigOp',
]);

/** Round C4gh closure-gate additions mirror (`C4GH_SLICE_ADDITIONS` in `../nested-seeds.ts`). */
const C4GH_SLICE_ADDITIONS: ReadonlySet<string> = new Set([
  'At', 'OrderByItem', 'DdlOpKind', 'DdlOpState', 'PurgeScope', 'SubAction',
  'OrderBy', 'ChgrpOp', 'ChmodOp', 'ChownOp', 'PurgeHistoryOp', 'AlterSubscriptionOp',
]);

const STRUCT_ORACLE_SEEDS: ReadonlySet<string> = new Set([
  'BufferConfigDto', 'SetBufferConfigOp', 'BatchLimits', 'OrderBy', 'OrderByItem',
  'ChgrpOp', 'ChmodOp', 'ChownOp', 'PurgeHistoryOp', 'AlterSubscriptionOp',
  // Round grammar (mirror of `../nested-seeds.ts`; buffer_config_tests.rs
  // 184-201, buffer_ops_tests.rs 48-62, interner_delta_tests.rs 9-74).
  'BufferConfigPatch', 'AlterBufferConfigOp', 'InternerDelta',
  'SchemaMigrationPredecessor', // round C4d: the [u8; 32] widening rider
  // Round C4hi: the six adapter-riding plain structs (mirror of
  // `../nested-seeds.ts`; delete_op_tests.rs 21-24/106-244,
  // call_op_tests.rs 12-14/34-85, subscription_tests.rs 59-75/183-403,
  // group_by_tests.rs 16-29/42-96, repo_ops_tests.rs 36-81/94-301).
  'DeleteOp', 'CallOp', 'SubscriptionSource', 'GroupBy', 'CreateRepoOp', 'AlterRepoOp',
]);
// Round grammar seeds (mirror of `../nested-seeds.ts`).
const DOUBLE_OPTION_STRUCT_SEEDS: ReadonlySet<string> = new Set(['BufferConfigPatch']);
const TUPLE_PAIR_STRUCT_SEEDS: ReadonlySet<string> = new Set(['InternerDelta']);
const GRAMMAR_SLICE_ADDITIONS: ReadonlySet<string> = new Set(['BufferConfigPatch']);
// Round grammar fail-closed enum gate (independent mirror of
// `../nested-seeds.ts` `EXT_ENUM_VARIANT_FORM_SEEDS`): exact `Enum::variant`
// keys whose variant members ride the two new member forms. Empty today.
const EXT_ENUM_VARIANT_FORM_SEEDS: ReadonlySet<string> = new Set<string>([]);
const PINNED_SKIP_VALUES = new Set(['Option::is_none', 'is_false', 'Vec::is_empty', 'FkAction::is_no_action']);

/** Structural admissibility of an externally tagged enum candidate (mirror). */
function extEnumAdmissible(name: string, entry: SnapshotType, slice: ReadonlySet<string>): boolean {
  for (const fact of entry.serde ?? []) {
    if (fact.name === 'flatten') return false;
  }
  const variants = entry.variants ?? [];
  if (variants.length === 0) return false;
  return variants.every((variant) => {
    if (variant.shape === 'unit') return true;
    if (variant.shape !== 'struct' && variant.shape !== 'newtype') return false;
    const fields = variant.fields ?? [];
    if (fields.length === 0) return false;
    return (
      fields.every((field) => memberAdmissible(field, slice)) &&
      // Round grammar fail-closed enum gate (independent mirror of
      // `../generate-nested.ts`): a variant member riding one of the two new
      // member forms joins ONLY through this closed enum+variant seed set,
      // never through the general struct oracle seeds. Empty today: the
      // snapshot carries no such variant member, so this admits nothing.
      fields.every(
        (field) =>
          !(
            (field.type === 'Option<Option<u64>>' &&
              (field.serde ?? []).some((fact) => fact.name === 'deserialize_with' && fact.value === 'deserialize_double_option')) ||
            field.type === 'Vec<(u64, String)>'
          ) || EXT_ENUM_VARIANT_FORM_SEEDS.has(`${name}::${variant.wire}`),
      ) &&
      // Round C4hi fail-closed enum gate (independent mirror of
      // `../generate-nested.ts`): a variant member riding the exact
      // `Vec<FieldPath>` widening joins ONLY through its own owner/member
      // pair seed — the key `${enumName}::${variant.wire}.${field.wire}` in
      // the SAME closed seed set as the plain-struct pair gate above
      // (`VEC_FIELD_PATH_MEMBER_SEEDS`, exactly `GroupBy.fields` today, so
      // no enum-variant member is seeded and this admits nothing).
      fields.every(
        (field) =>
          field.type !== 'Vec<FieldPath>' ||
          VEC_FIELD_PATH_MEMBER_SEEDS.has(`${name}::${variant.wire}.${field.wire}`),
      )
    );
  });
}

/** The member rule mirror of `../generate-nested.ts` (C4c-1/C4c-2 shape).
 * Generic over the field row so the tests' narrow helper rows (and any
 * snapshot-derived row) are accepted without strict excess-property
 * complaints; only the members read below are constrained. */
export function memberAdmissible<F extends {
  readonly wire?: string;
  readonly type: string;
  readonly serde?: readonly { readonly name: string; readonly value?: string }[];
}>(field: F, slice: ReadonlySet<string>): boolean {
  const facts = field.serde ?? [];
  for (const fact of facts) {
    if (fact.name === 'flatten') return false;
    // Round grammar: the pinned double-option rule on the exact type is a
    // pinned byte rule (see `../nested-seeds.ts`).
    const pinnedDoubleOption =
      fact.value === 'deserialize_double_option' && field.type === 'Option<Option<u64>>';
    if (
      fact.name === 'deserialize_with' &&
      fact.value !== 'deserialize_tx_isolation' &&
      !pinnedDoubleOption
    ) {
      return false;
    }
    if (fact.name === 'skip_serializing_if' && (fact.value === undefined || !PINNED_SKIP_VALUES.has(fact.value))) return false;
    // Mirror of `memberTag`'s pinned `with` rules: serde_bytes on the exact
    // `Vec<u8>`, and (C4c-2 continuation) `record_id_wire` on `RecordId`.
    if (
      fact.name === 'with' &&
      !(fact.value === 'serde_bytes' && field.type === 'Vec<u8>') &&
      !(fact.value === 'record_id_wire' && shortName(field.type) === 'RecordId')
    ) {
      return false;
    }
  }
  let type = field.type;
  const optionMatch = /^Option<(.+)>$/.exec(type);
  if (optionMatch !== null) type = optionMatch[1]!;
  if (field.type === 'Option<Option<u64>>' && facts.some((fact) => fact.name === 'deserialize_with' && fact.value === 'deserialize_double_option')) return true;
  if (newtypeTerminal(type) || /^\[String; \d+\]$/.test(type) || /^\[u8; \d+\]$/.test(type)) return true;
  if (type === 'Vec<u8>') return facts.some((fact) => fact.name === 'with' && fact.value === 'serde_bytes');
  if (field.type === 'Vec<(u64, String)>') return true; // round grammar
  const vecMatch = /^Vec<(.+)>$/.exec(type);
  const base = shortName(vecMatch === null ? type : vecMatch[1]!);
  // Round C4hi: the exact `Vec<FieldPath>` alias-element form (memberTag parity).
  if (field.type === 'Vec<FieldPath>') return true;
  return (vecMatch === null && base === 'FieldPath') || slice.has(base) || ADAPTER_ORACLE_SEEDS.has(base);
}

// Import-time selection: MUST stay below every const `sliceSelection()` reads (TDZ).
export const SLICE = sliceSelection();
