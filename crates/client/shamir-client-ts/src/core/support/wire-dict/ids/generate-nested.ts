/**
 * Pure generator for the nested slice tables of the wire dictionary (round
 * C3, task #2030; round C4a adds the externally tagged enum family; round
 * C4c-1 adds the NEWTYPE variant of the externally tagged family, the
 * `usize`/`f64` terminals, fixed-size string arrays `[String; N]`, the
 * `FieldPath` alias and the pinned `BatchLimits` default functions).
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
 *   value `dv` and the serde facts).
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
 * it remains the ONLY unseeded exclusion). Hand-written `indexed`
 * types (the snapshot's `ByteBuf`
 * and `DurabilityOverride`, both `impl: hand_written`) are NOT derived plain
 * structs and stay out. `Option`/`Vec` wrappers are transparent for
 * membership. `SecretString` is seeded in (see the oracle above).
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
const SKIP_VALUES = new Set(['Option::is_none', 'is_false', 'Vec::is_empty', 'FkAction::is_no_action']);

/** Pinned `default = "fn"` values (see the module doc). */
const DEFAULT_FNS: Readonly<Record<string, string>> = {
  default_repo: "'main'",
  default_query_version: '0',
  // Round C4c-1: the ten `BatchLimits` default functions of
  // `src/ops/batch/req/batch_limits.rs`, pinned byte for byte by the
  // `LIMITS_NUMERIC`/`LIMITS_NAMED` goldens of
  // `converted/roots_side/execute_oracle_tests.rs` (lines 200-220, asserted
  // at lines 618-632: fixmap 0x8a, ten members, 41/195 bytes).
  default_max_queries: '50',
  default_max_dependency_depth: '10',
  default_max_execution_time_secs: '30',
  default_max_result_size: '10485760',
  default_max_nesting_depth: '4',
  default_max_iterations: '1000',
  default_max_total_queries: '10000',
  default_max_total_work: '1000000',
  default_max_page_size: '100000',
  default_max_offset: '1000000',
};

/**
 * Round C4c-1: the closed member-type alias table for snapshot-foreign type
 * texts. `FieldPath` is a plain `pub type FieldPath = Vec<String>` alias
 * (`read/core/field_path.rs:2`) and is NOT a snapshot type, so the
 * fail-closed generator cannot resolve it from `snapshot.types`; the alias
 * is pinned by the `AggregateField` goldens (the `Field` payload is a bare
 * string array: `0x91 0xa1 78` for `["x"]` and `0x90` for the empty vector,
 * `converted/read_side/untagged/aggregate_field_tests.rs` lines 15-27).
 * NOTE: the alias is admitted through `memberTag` (seeded-enum variant
 * members) AND — since round C4gh, proven by the `OrderByItem`/`OrderBy`
 * exact-byte goldens (`converted/read_side/clause/order_by_tests.rs` lines
 * 19-34: the `field` member at key 0 is a bare string array; lines 75-86 pin
 * the omitted-direction default decode and canonical re-encode) — in the
 * PLAIN STRUCT membership check below; before C4gh a plain struct member of
 * type `FieldPath` kept its struct OUT of the slice.
 */
const MEMBER_TYPE_ALIASES: Readonly<Record<string, string>> = {
  FieldPath: 'string-array',
};

/** Fixed-size string array `[String; N]` (round C4c-1, `ResourceRef`). */
const FIXED_STRING_ARRAY = /^\[String; (\d+)\]$/;

/**
 * The closed list of the slice types round C4c-1 ADDS (the oracle-seeded
 * enums plus the plain `BatchLimits` struct): a struct that closes over one
 * of these needs its own converted exact-byte oracle (see
 * `STRUCT_ORACLE_SEEDS`).
 */
const C4C1_SLICE_ADDITIONS: ReadonlySet<string> = new Set([
  'ActivityRow',
  'ResourceRef',
  'SelectExprValue',
  'AggregateField',
  'NumDto',
  'BatchLimits',
  'BufferConfigDto',
  'SetBufferConfigOp',
]);

/**
 * Round C4gh closure gate additions: the externally tagged enums the round
 * seeds by oracle (`EXT_ENUM_ORACLE_SEEDS`). A plain struct that closes over
 * one of these (or over the `FieldPath` alias, itself a C4gh widened fact)
 * must carry its own converted exact-byte oracle seed in
 * `STRUCT_ORACLE_SEEDS` below instead of silently riding the closure.
 */
const C4GH_SLICE_ADDITIONS: ReadonlySet<string> = new Set([
  'At',
  'OrderByItem',
  'DdlOpKind',
  'DdlOpState',
  'PurgeScope',
  'SubAction',
  'OrderBy',
  'ChgrpOp',
  'ChmodOp',
  'ChownOp',
  'PurgeHistoryOp',
  'AlterSubscriptionOp',
]);

/**
 * The CLOSED list of plain structs whose eligibility depends on a round
 * C4c-1 widened fact (see the module doc) AND whose exact numeric bytes a
 * converted oracle pins with golden literals:
 * - `BufferConfigDto`:
 *   `converted/ddl_side/repo_repl_source_tests/buffer_config_tests.rs`
 *   `DTO_MINIMAL` (line 35: `84 00 00 01 00 03 00 04 00`) and `DTO_FULL`
 *   (lines 40-45), shared JSON vector `buffer-config-dto-minimal`;
 * - `SetBufferConfigOp`: `buffer_ops_tests.rs` `SET_MINIMAL` (lines 30-34:
 *   `83 00 a1 74 01 a4 "main" 02 <DTO>`) and `SET_TTL` (lines 40-43),
 *   shared JSON vector `set-buffer-config-op-minimal`.
 * - `BatchLimits`: `converted/roots_side/execute_oracle_tests.rs`
 *   `LIMITS_NUMERIC` (lines 200-220: ten `usize`/`u64` members, 41 bytes),
 *   shared JSON vector `batch-limits-default`.
 * Round C4gh additions (each pinned by its own converted oracle):
 * - `OrderByItem`: `converted/read_side/clause/order_by_tests.rs`
 *   `ITEM_FULL` (line 19), `ITEM_DEFAULT` (line 23), `ITEM_ABSENT` (line 26)
 *   and the hole/canonical pair (lines 30-34);
 * - `OrderBy`: `converted/read_side/clause/order_by_clause_tests.rs`
 *   `ORDER_EMPTY` (line 24) and `ORDER_TWO_ITEMS` (lines 28-31);
 * - `ChgrpOp`/`ChmodOp`/`ChownOp`:
 *   `converted/batch_side/small_ops/access_ops_tests/chmod_chown_tests.rs`
 *   lines 18-31 (u16 boundaries) and 42-91 (skip holes);
 * - `PurgeHistoryOp`: `converted/batch_side/small_ops/purge_tests.rs`
 *   (nested frames from line 127 on);
 * - `AlterSubscriptionOp`:
 *   `converted/ddl_side/repo_repl_source_tests/subscription_tests.rs`
 *   `ALTER_SUB_PAUSE`/`ALTER_SUB_RESUME`/`ALTER_SUB_SET_PROFILE` (lines
 *   52-57, asserted 146-181).
 * A widened-eligibility struct NOT in this list fails closed and stays out
 * (`ActivityPage` — no converted oracle pins its exact bytes, plan §1.3; it
 * appears only as a roundtrip sample in
 * `converted/roots_side/response_tests.rs:236-240`).
 */
const STRUCT_ORACLE_SEEDS: ReadonlySet<string> = new Set([
  'BufferConfigDto',
  'SetBufferConfigOp',
  'BatchLimits',
  // Round C4gh (see the doc above for the pinning oracles).
  'OrderBy',
  'OrderByItem',
  'ChgrpOp',
  'ChmodOp',
  'ChownOp',
  'PurgeHistoryOp',
  'AlterSubscriptionOp',
]);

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
    // Round C4gh: the `FieldPath` alias admission is a widened fact too.
    if (base === 'FieldPath') return true;
    if (C4C1_SLICE_ADDITIONS.has(base) && slice.has(base)) return true;
    return C4GH_SLICE_ADDITIONS.has(base) && slice.has(base);
  });
}

/** Pinned Rust `#[default]` unit-enum variants (see the module doc). */
const ENUM_DEFAULTS: Readonly<Record<string, string>> = {
  FkAction: "'no_action'",
  UpdateReturnMode: "'changed'",
  ReplDirection: "'pull'",
  ReplMode: "'read_only'",
  // Round C4gh: `#[default] asc` of `OrderDirection`, pinned byte for byte
  // by the `OrderByItem` goldens (`order_by_tests.rs` `ITEM_DEFAULT` line 23
  // and `ITEM_ABSENT` lines 26, 75-86: the omitted direction decodes to
  // index 0 and re-encodes at key 1 as `0x01 0x00`).
  OrderDirection: "'asc'",
};

/**
 * The CLOSED seed list of externally tagged enums of the slice: every entry
 * must be a derived enum with unit/newtype/struct variants only whose numeric
 * bytes a
 * Rust oracle under `wire/codec/tests/derive/converted/` pins with exact
 * golden literals. Enum `tag`/`content`/`untagged` metadata describes the
 * NAMED form and does not by itself exclude. Candidates that stay OUT:
 * `ReplRequest`/`ReplResponse` (explicitly forbidden by the committed round
 * brief; round C4c-1 admits the former brief exclusions `ResourceRef`
 * (fixed `[String; N]` members are now the pinned `string-array` + `len`
 * rule) and `ActivityRow` (`usize` members are now the terminal `u64` tag)),
 * `SelectItem`/`SelectExpr`/`Pagination`/`Temporal` (members
 * outside the slice, `Box<SelectExpr>` recursion, `deserialize_with`
 * `deserialize_aggregate_input`, `with` `opt_record_id_base58`),
 * `ExportPhase`/`ExportFailure`/`ChangeOpKind` (structurally eligible but NO
 * converted oracle pins their exact enum bytes, and none of the three is
 * mentioned in `converted/` at all). Round C4gh: `DdlOpKind`/`DdlOpState`/
 * `PurgeScope` are no longer exclusions — each now has its own converted
 * exact-byte oracle (`ddl_op_kind_tests.rs`, `ddl_op_state_tests.rs`,
 * `purge_tests.rs`; see `EXT_ENUM_ORACLE_SEEDS`). `Temporal` stays out: its
 * converted test explicitly lacks exact `At`/`OrderDirection` coverage, so
 * no oracle pins its numeric bytes.
 */
/**
 * The CLOSED list of externally tagged enums whose Rust type is a PLAIN
 * `#[derive(Serialize, Deserialize)]` enum (round C4gh): plain Serde
 * classifies an unknown UNSIGNED variant identifier as `decode`, unlike the
 * custom generated wire enums which classify it as `invalid-identifier`.
 * Pinned by the oracle rejection tests `at_tests.rs` lines 143-151,
 * `purge_tests.rs` lines 236-247 and `subscription_tests.rs` lines 271-290.
 */
const PLAIN_SERDE_EXT_ENUMS: ReadonlySet<string> = new Set([
  'At',
  'DdlOpKind',
  'DdlOpState',
  'PurgeScope',
  'SubAction',
]);

/**
 * Round C4gh: the entries the round ADDS to the generated tables. These are
 * emitted in a COMPACT form (each struct entry, and each non-unit variant of
 * an ext enum, on a single line with the member rows inline) to keep the
 * generated module within its 1000-line budget; each member row string is
 * still the exact `memberRowText(...)` text. Pre-C4gh entries keep the
 * original multi-line layout.
 */
const C4GH_COMPACT_NAMES: ReadonlySet<string> = new Set([
  'At',
  'DdlOpKind',
  'DdlOpState',
  'PurgeScope',
  'SubAction',
  'ChmodOp',
  'ChownOp',
  'ChgrpOp',
  'OrderBy',
  'OrderByItem',
  'PurgeHistoryOp',
  'AlterSubscriptionOp',
]);

const EXT_ENUM_ORACLE_SEEDS: ReadonlySet<string> = new Set([
  // `converted/read_side/visibility_tests.rs` lines 43-113 pin the exact
  // numeric goldens of both types (`VisibilityState::Visible` = 00,
  // `Pending` = 81 01 83 .. , `VisibilityWait::Strict` = 00,
  // `Bounded` = 81 01 81 00 ..) and lines 115-119 run the shared
  // typed-error contract over both.
  'VisibilityWait',
  'VisibilityState',
  // `converted/read_side/tagged/list_op_tests.rs` pins the exact numeric
  // goldens of all eight `ListOp` variants (lines 44-112: unit variants as
  // the bare id `00`/`01`/`04`/`06`, struct variants as the one-entry map
  // `81 <id> <payload-map>`, with the `default_repo` = "main" default
  // decodable at line 146-150) and lines 161-194 pin the typed-error cases
  // (unknown outer variant `81 63 c0` = invalid-identifier, wrong member
  // type `81 02 81 00 c0` = decode, positional payload array =
  // `StrictIdsError::PositionalStruct`).
  'ListOp',
  // `converted/read_side/untagged/group_ref_tests.rs` pins the exact numeric
  // goldens of both variants (lines 14-87: `Name` = `81 00 81 00 <str>`,
  // `Id` = `81 01 81 00 <u64>`, including the empty-string and `u64::MAX`
  // boundaries) and lines 97-130 pin the typed-error cases (unknown outer
  // variant id `81 02 c0` = invalid-identifier, integer where the `name`
  // string is expected `81 00 81 00 03` = decode, positional payload array =
  // `StrictIdsError::PositionalStruct`). The enum-level `untagged` metadata
  // describes the NAMED form only: the derived NUMERIC form is the same
  // externally tagged grammar.
  'GroupRef',
  // Round C4c-1: the NEWTYPE-VARIANT and mixed-shape enum candidates of the
  // round brief, each with the converted oracle that pins its exact numeric
  // bytes:
  // - `ActivityRow` (`tag = kind`, remote = Self — the NAMED form only):
  //   `converted/admin_side/activity_row_tests.rs` pins the Session golden
  //   (lines 103-110: `81 00 87 00 01 ...`), the Cursor golden (lines
  //   146-149) and the typed-error matrix (lines 210-260); the `usize`
  //   members (`open_transactions`/`open_cursors`) serialize exactly as
  //   `u64`.
  'ActivityRow',
  // - `ResourceRef` (untagged, deny_unknown_fields): six STRUCT variants
  //   pinned by `converted/batch_side/resource_ref_tests.rs` lines 45-99
  //   (one-entry map `{id: {0: payload}}`, the `[String; 2]`/`[String; 3]`
  //   Store/Table payloads as plain string arrays) and the typed-error cases
  //   at lines 103-150 (unknown id `81 06 c0` = invalid-identifier, wrong
  //   payload type = Decode).
  'ResourceRef',
  // - `SelectExprValue` (untagged): unit `Null` = bare `00` and the four
  //   newtype variants as one-entry maps, pinned by
  //   `converted/read_side/untagged/select_expr_value_tests.rs` lines 20-56.
  'SelectExprValue',
  // - `AggregateField` (untagged): newtype `Field(FieldPath)` = `81 00 91 a1 78`
  //   and unit `All` = bare `01`, pinned by
  //   `converted/read_side/untagged/aggregate_field_tests.rs` lines 15-27;
  //   the rejection classes at lines 60-90 (unknown index `81 02 c0` =
  //   InvalidIdentifier, string where the array is expected `81 00 a1 78` =
  //   Decode) pin the reject-vector classes.
  'AggregateField',
  // - `NumDto` (untagged): `Int(i64)` = `81 00 05`, `F64(f64)` =
  //   `81 01 cb 3f f8 ..`, pinned by
  //   `converted/read_side/untagged/num_dto_tests.rs` lines 17-38.
  'NumDto',
  // Round C4gh: the read-chain leaf, access/purge, subscription and DDL
  // enum candidates, each with the converted oracle that pins its exact
  // numeric bytes:
  // - `At` (externally tagged, two NEWTYPE variants `Version(u64)` /
  //   `Timestamp(u64)`): `converted/read_side/clause/at_tests.rs` pins every
  //   u64 boundary of both variants (lines 16-63, asserted 77-133) and the
  //   rejection classes (lines 143-151: string/signed identifier =
  //   invalid-identifier, unknown id / wrong payload = decode).
  'At',
  // - `DdlOpKind` (11 struct variants over strings):
  //   `converted/ddl_side/ddl_op_kind_tests.rs` pins every variant golden
  //   (lines 53-95, asserted 97-226) and the rejection classes (lines
  //   236-249).
  'DdlOpKind',
  // - `DdlOpState` (unit `in_progress`/`unknown`, struct `succeeded` /
  //   `succeeded_via_crash_recovery` / `failed`):
  //   `converted/ddl_side/ddl_op_state_tests.rs` pins the unit ids (lines
  //   67-70), the u64 boundary grids (lines 18-65, asserted 119-171), the
  //   `Failed` golden (line 161) and the rejection classes (lines 190-201).
  'DdlOpState',
  // - `PurgeScope` (two struct variants over one `u64`):
  //   `converted/batch_side/small_ops/purge_tests.rs` pins both variants at
  //   the full u64 boundary grid (lines 40-124).
  'PurgeScope',
  // - `SubAction` (unit `pause`/`resume`, newtype `set_profile(String)`):
  //   `converted/ddl_side/repo_repl_source_tests/subscription_tests.rs`
  //   `SUB_ACTION_PAUSE`/`SUB_ACTION_RESUME`/`SUB_ACTION_SET_PROFILE`
  //   (lines 37-43, asserted 78-90; rejections 263-292).
  'SubAction',
]);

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
      // Round C4a: an externally tagged enum whose enum-level metadata is only
      // the NAMED-form `tag` may be verdict `named`; its NUMERIC bytes are
      // derived by the WireCodec derive, so an oracle-seeded enum candidate
      // bypasses the `indexed` gate.
      const extCandidate =
        entry.kind === 'enum' && entry.impl === 'derived' && EXT_ENUM_ORACLE_SEEDS.has(name);
      if (entry.verdict !== 'indexed' && !extCandidate) continue;
      if (entry.kind === 'enum') {
        const variants = entry.variants ?? [];
        if (variants.length > 0 && variants.every((variant) => variant.shape === 'unit')) {
          slice.add(name);
          changed = true;
        } else if (extCandidate && extEnumAdmissible(entry, slice)) {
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
          // Round C4gh: the closed `MEMBER_TYPE_ALIASES` entries (only
          // `FieldPath`) are admitted as plain struct members — the
          // `OrderByItem`/`OrderBy` oracles pin the alias bytes exactly.
          if (
            baseIsTerminal(base) ||
            Object.hasOwn(MEMBER_TYPE_ALIASES, base) ||
            slice.has(base)
          ) {
            continue;
          }
          ok = false;
        }
        // Round C4c-1 oracle gate: a struct whose closure rides a widened
        // terminal or one of the round's own slice additions must be pinned
        // by a converted exact-byte oracle (`STRUCT_ORACLE_SEEDS`); an
        // unpinned one fails closed and stays out.
        if (ok && structNeedsOracleSeed(fields, slice) && !STRUCT_ORACLE_SEEDS.has(name)) {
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
function extEnumAdmissible(entry: SnapshotType, slice: ReadonlySet<string>): boolean {
  for (const fact of entry.serde ?? []) {
    // Only `flatten` changes the enum-level representation; `tag`/`content`/
    // `untagged` metadata describes the NAMED form and does not exclude.
    if (fact.name === 'flatten') {
      return false;
    }
  }
  const variants = entry.variants ?? [];
  if (variants.length === 0) return false;
  return variants.every((variant) => {
    if (variant.shape === 'unit') return true;
    if (variant.shape !== 'struct' && variant.shape !== 'newtype') return false;
    const fields = variant.fields ?? [];
    if (fields.length === 0) return false;
    try {
      for (const field of fields) {
        for (const fact of field.serde ?? []) {
          if (fact.name === 'flatten') return false;
        }
        memberTag(field, slice);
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
export function memberTag(field: SnapshotField, slice: ReadonlySet<string>): { option: boolean; vec: boolean; tag: string; len?: number } {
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
  // Round C4c-1: a fixed-size `[String; N]` member is the `string-array`
  // tag with the pinned length (ResourceRef Store/Table, oracle above).
  const fixed = FIXED_STRING_ARRAY.exec(type);
  if (fixed !== null) {
    return { option, vec: false, tag: 'string-array', len: Number(fixed[1]) };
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
    const base = shortName(vecMatch[1]!);
    if (!slice.has(base)) fail(`Vec element outside the slice on field "${field.wire}"`);
    return { option, vec: true, tag: base };
  }
  // Round C4c-1: the closed alias table (see `MEMBER_TYPE_ALIASES`).
  const base = shortName(type);
  // Own keys only: a type named `constructor`/`toString` must not resolve to an
  // inherited `Object.prototype` member.
  const alias = Object.hasOwn(MEMBER_TYPE_ALIASES, base) ? MEMBER_TYPE_ALIASES[base] : undefined;
  if (alias !== undefined) return { option, vec: false, tag: alias };
  if (!slice.has(base)) fail(`member outside the slice on field "${field.wire}"`);
  return { option, vec: false, tag: base };
}

/** One emitted member row of a struct table. */
function memberRowText(index: number, field: SnapshotField, tag: string, option: boolean, vec: boolean, len?: number): string {
  const parts = [
    `index: ${index}`,
    `wire: '${field.wire}'`,
    `type: '${tag}'`,
  ];
  if (len !== undefined) parts.push(`len: ${len}`);
  parts.push(`option: ${option ? 'true' : 'false'}`);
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
 * The nested slice tables of the wire dictionary (rounds C3, C4a, C4c-1
 * and C4gh):
 * for every type the selection rule selects (plain unit enums, externally
 * tagged enums with unit, NEWTYPE and struct variants, transparent newtypes
 * over a terminal, derived plain structs whose members are terminal,
 * \`Option\`/\`Vec\` of terminal or another slice type), the ordered
 * unit-variant table (\`SLICE_ENUMS\`, declaration order), the ordered
 * variant table of the externally tagged enums (\`SLICE_EXT_ENUMS\`, with the
 * \`deny_unknown_fields\` flag, per-variant \`newtype\` flags and
 * per-struct/newtype-variant member tables), the inner terminal tag of a
 * transparent newtype (\`SLICE_NEWTYPES\`) and the member table of a plain
 * struct in declaration order (\`SLICE_STRUCTS\`, with the
 * \`deny_unknown_fields\` flag). Round C4gh additionally marks the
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
    // ALL-UNIT enums only: a mixed unit/struct enum in the slice belongs in
    // `SLICE_EXT_ENUMS` below (emitting it here would double-classify it in
    // `root/nested.ts`, which checks `ENUMS` before `EXT_ENUMS` and would
    // route it to the numeric unit-variant codec).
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
    // every slice enum that is not all-unit (i.e. has at least one newtype
    // or struct variant among unit/newtype/struct variants). The all-unit
    // enums were already
    // emitted into `SLICE_ENUMS` above, so no enum is classified twice.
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
        const { option, vec, tag, len } = memberTag(field, slice);
        const row = memberRowText(0, field, tag, option, vec, len);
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
        const { option, vec, tag, len } = memberTag(field, slice);
        return memberRowText(fieldIndex, field, tag, option, vec, len);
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
      const { option, vec, tag, len } = memberTag(field, slice);
      return memberRowText(index, field, tag, option, vec, len);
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
  out.push('});\n');
  return out.join('');
}
