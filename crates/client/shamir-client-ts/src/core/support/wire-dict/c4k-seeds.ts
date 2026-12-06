/**
 * Round C4k (task #2030, prompt 277) seed additions, kept in their OWN seed
 * file so `nested-seeds.ts` stays within its 1000-line budget. The sets
 * below AUGMENT the closed lists of `nested-seeds.ts` exactly by the round
 * C4k entries; every generator consumer that must see the round additions
 * imports THESE names (the generator's other seeds still come from
 * `nested-seeds.ts`). The mirrors in `__tests__/adapter-mirror.ts` and
 * `__tests__/c4k-mirror.test.ts` stay independently pinned.
 */
import { ADAPTER_MODULE_NAMES, ADAPTER_ORACLE_SEEDS } from './ids/nested-seeds.js';

/** The C4k adapter seeds (only difference vs. `ADAPTER_ORACLE_SEEDS`):
 * `FieldRuleDto`, the flat 21-field mode-aware serde pair — exact numeric
 * goldens `SIMPLE_NUMERIC`/`KEYSET_MIN_NUMERIC`/`MINIMAL_NUMERIC`/
 * `FULL_NUMERIC` (`converted/ddl_side/field_rule_tests.rs` lines 94-199,
 * asserted 290-446). `QueryRecord` STAYS OUT: no converted oracle pins its
 * exact numeric bytes with golden literals (`response_tests.rs` variant 27
 * asserts against `wire_encode` and prefix/roundtrip only). */
export const C4K_ADAPTER_ORACLE_SEEDS: ReadonlySet<string> = new Set([
  ...ADAPTER_ORACLE_SEEDS,
  'FieldRuleDto',
]);

/** The C4k module-name mapping (only difference vs. `ADAPTER_MODULE_NAMES`):
 * kebab-case of the Rust type name; the round subfolder `impl/c4k/`. */
export const C4K_ADAPTER_MODULE_NAMES: Readonly<Record<string, string>> = {
  ...ADAPTER_MODULE_NAMES,
  FieldRuleDto: 'field-rule-dto',
};

/** Round C4k BLOCKED list entry: `Select` closes over the C4j2 addition
 * `SelectItem` and its exact bytes are the `Select::all()` sub-frame of the
 * ReadQuery golden (`read_query_tests.rs` NUMERIC bytes 10-15 `82 00 91 00
 * 01 c2`, asserted 56 against the REAL encoder) — but seeding it would grow
 * the slice graph's longest path / `SLICE_DEPTH_BUDGET` from 4 to 5, which
 * needs an owner budget decision. Blocked this round; do not remove this
 * entry without that decision. */
export const C4K_BLOCKED_TYPES: ReadonlySet<string> = new Set(['Select']);
