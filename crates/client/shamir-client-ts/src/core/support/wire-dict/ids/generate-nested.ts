/**
 * Pure generator for the nested slice tables of the wire dictionary (round
 * C3, task #2030).
 *
 * `generateNestedTables(snapshot)` recomputes the SELECTION RULE over the
 * parsed snapshot and returns the exact text of the generated module
 * `nested.gen.ts`:
 * - `SLICE_ENUMS`: for every plain unit enum in the slice, its variant wire
 *   names in declaration order (the value on the wire is the bare unsigned
 *   declaration index, pinned by `shamir-wire-derive/src/lib.rs:121`
 *   `serialize_u64(#id)` / `indexed_keys.rs` `serialize_unit_variant`);
 * - `SLICE_NEWTYPES`: for every transparent newtype over a terminal, the
 *   inner terminal tag (`CursorId`/`RequestExecId` over `u64`); `SecretString`
 *   joins as `'string'` (hand-written transparent pass-through, pinned by
 *   `crates/foundation/shamir-types/src/entries/secret.rs` serialize/
 *   deserialize);
 * - `SLICE_STRUCTS`: for every plain struct in the slice, the
 *   `deny_unknown_fields` flag and the member table in declaration order
 *   (index, wire name, a type tag — a terminal tag or another slice type —
 *   the `option` flag, an optional `vec: true` for `Vec` of a slice type, an
 *   optional pinned default value `dv` and the serde facts).
 *
 * SELECTION RULE (fixed point over `types`): verdict `indexed` AND (a plain
 * unit enum | a transparent newtype over a terminal | a DERIVED plain struct
 * with at least one field, no `flatten`, no `deserialize_with`, no `with`
 * other than `serde_bytes` on `Vec<u8>`, whose every member's unwrapped base
 * type is terminal or in the slice). Hand-written `indexed` types (the
 * snapshot's `ByteBuf` and `DurabilityOverride`, both `impl: hand_written`)
 * are NOT derived plain structs and stay out. `Option`/`Vec` wrappers are
 * transparent for membership. `SecretString` is seeded in (see the oracle
 * above).
 *
 * The function FAILS CLOSED: an unpinned `skip_serializing_if` value (only
 * `Option::is_none`, `is_false`, `Vec::is_empty`,
 * `FkAction::is_no_action` are pinned), an unpinned default (only
 * `default_repo` = "main", `default_query_version` = 0, the Rust `Default`
 * of `Option`/`Vec`/`bool`/integers/`String`, and the `#[default]` variants
 * of `FkAction` (`no_action`, fk_action.rs:44-52), `UpdateReturnMode`
 * (`changed`, ops/write/types.rs:17-25), `ReplDirection` (`pull`) and
 * `ReplMode` (`read_only`), admin/types/repl/repl_ops.rs:68-94) or a member
 * outside the slice aborts the generation instead of guessing a byte rule.
 *
 * The function is pure and never mutates its input; the drift test
 * `ids/__tests__/ids-drift.test.ts` regenerates this text and asserts
 * equality with the committed `nested.gen.ts`.
 */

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
  readonly variants?: readonly { readonly wire: string; readonly shape: string }[];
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
  'u8', 'u16', 'u32', 'u64', 'i8', 'i16', 'i32', 'i64', 'bool', 'string', 'bytes', 'string-array',
]);

/** `skip_serializing_if` values the byte rule can pin (see the module doc). */
const SKIP_VALUES = new Set(['Option::is_none', 'is_false', 'Vec::is_empty', 'FkAction::is_no_action']);

/** Pinned `default = "fn"` values (see the module doc). */
const DEFAULT_FNS: Readonly<Record<string, string>> = {
  default_repo: "'main'",
  default_query_version: '0',
};

/** Pinned Rust `#[default]` unit-enum variants (see the module doc). */
const ENUM_DEFAULTS: Readonly<Record<string, string>> = {
  FkAction: "'no_action'",
  UpdateReturnMode: "'changed'",
  ReplDirection: "'pull'",
  ReplMode: "'read_only'",
};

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

/** Terminal classification of a raw (possibly wrapped) type, C2 parity. */
function terminalTag(type: string): string | undefined {
  if (type === 'bool') return 'bool';
  if (type === 'String') return 'string';
  if (type === 'Vec<String>') return 'string-array';
  if (/^[ui](8|16|32|64)$/.test(type)) return type;
  return undefined;
}

/** Rust-level terminal membership of an unwrapped base type (C2 parity). */
function baseIsTerminal(base: string): boolean {
  return (
    base === 'bool' ||
    base === 'String' ||
    base === 'Vec<u8>' ||
    base === 'Vec<String>' ||
    /^[ui](8|16|32|64)$/.test(base)
  );
}

/** Rust type name of a path-carrying type text (`crate::x::Y` → `Y`). */
function shortName(type: string): string {
  const at = type.lastIndexOf('::');
  return at === -1 ? type : type.slice(at + 2);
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
      if (entry.verdict !== 'indexed') continue;
      if (entry.kind === 'enum') {
        const variants = entry.variants ?? [];
        if (variants.length > 0 && variants.every((variant) => variant.shape === 'unit')) {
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
            if (fact.name === 'deserialize_with') ok = false;
            if (fact.name === 'with' && !(fact.value === 'serde_bytes' && field.type === 'Vec<u8>')) ok = false;
          }
          // `Vec<u8>` is terminal `bytes` ONLY under `with: serde_bytes`; an
          // unannotated `Vec<u8>` is not admissible.
          if (field.type === 'Vec<u8>' && !(field.serde ?? []).some((fact) => fact.name === 'with' && fact.value === 'serde_bytes')) {
            ok = false;
          }
          if (!ok) break;
          const { inner } = unwrap(field.type);
          const base = shortName(inner);
          if (baseIsTerminal(base) || slice.has(base)) continue;
          ok = false;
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
export function memberTag(field: SnapshotField, slice: ReadonlySet<string>): { option: boolean; vec: boolean; tag: string } {
  for (const fact of field.serde ?? []) {
    if (fact.name === 'skip_serializing_if' && (fact.value === undefined || !SKIP_VALUES.has(fact.value))) {
      fail(`unpinnable skip_serializing_if on field "${field.wire}"`);
    }
    if (fact.name === 'deserialize_with' && fact.value !== 'deserialize_tx_isolation') {
      fail(`deserialize_with on nested field "${field.wire}"`);
    }
    if (fact.name === 'with' && !(fact.value === 'serde_bytes' && field.type === 'Vec<u8>')) {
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
  const terminal = terminalTag(type);
  if (terminal !== undefined) return { option, vec: false, tag: terminal };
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
    const base = shortName(vecMatch[1]!);
    if (!slice.has(base)) fail(`Vec element outside the slice on field "${field.wire}"`);
    return { option, vec: true, tag: base };
  }
  const base = shortName(type);
  if (!slice.has(base)) fail(`member outside the slice on field "${field.wire}"`);
  return { option, vec: false, tag: base };
}

/** One emitted member row of a struct table. */
function memberRowText(index: number, field: SnapshotField, tag: string, option: boolean, vec: boolean): string {
  const parts = [
    `index: ${index}`,
    `wire: '${field.wire}'`,
    `type: '${tag}'`,
    `option: ${option ? 'true' : 'false'}`,
  ];
  if (vec) parts.push('vec: true');
  const dv = defaultLiteral(field);
  if (dv !== undefined) parts.push(`dv: ${dv}`);
  parts.push(`serde: ${serdePairsText(field.serde ?? [])}`);
  return `Object.freeze({ ${parts.join(', ')} })`;
}

/** Header of the generated module (must match the committed file). */
const MODULE_HEADER = `/**
 * GENERATED FILE - do not edit by hand.
 *
 * The nested slice tables of the wire dictionary (round C3): for every type
 * the selection rule selects (plain unit enums, transparent newtypes over a
 * terminal, derived plain structs whose members are terminal, \`Option\`/\`Vec\` of
 * terminal or another slice type), the ordered unit-variant table
 * (\`SLICE_ENUMS\`, declaration order), the inner terminal tag of a transparent
 * newtype (\`SLICE_NEWTYPES\`) and the member table of a plain struct in
 * declaration order (\`SLICE_STRUCTS\`, with the
 * \`deny_unknown_fields\` flag). Regenerated by the pure function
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
    if (!slice.has(name) || types[name]!.kind !== 'enum') continue;
    const wires = (types[name]!.variants ?? []).map((variant) => `'${variant.wire}'`).join(', ');
    out.push(`  '${name}': Object.freeze([${wires}]),\n`);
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
    out.push(`  '${name}': Object.freeze({\n`);
    out.push(`    deny: ${deny ? 'true' : 'false'},\n`);
    out.push('    fields: Object.freeze([\n');
    (entry.fields ?? []).forEach((field, index) => {
      const { option, vec, tag } = memberTag(field, slice);
      out.push(`      ${memberRowText(index, field, tag, option, vec)},\n`);
    });
    out.push('    ]),\n');
    out.push('  }),\n');
  }
  out.push('});\n');
  return out.join('');
}
