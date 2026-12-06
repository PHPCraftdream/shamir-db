/**
 * Round C4j2 (task #2140) pinned member-fact tables, split out of
 * `./generate-nested.ts` to keep that file within its 1000-line budget. The
 * mirrors (`ids/__tests__/adapter-mirror.ts`, `ids/__tests__/ids-drift.test.ts`)
 * restate these closed lists on purpose and must agree line by line.
 */
export { PINNED_DESERIALIZE_WITH, QUALIFIED_SKIP_VALUES, VEC_VEC_STRING_MEMBER_SEEDS } from './nested-seeds.js';

/**
 * Round C4j2 closure-gate: the CLOSED list of the round's OWN slice
 * additions. A plain struct whose membership closes over one of these types
 * is a widened-fact rider (the same rule as `C4C1_SLICE_ADDITIONS` /
 * `C4GH_SLICE_ADDITIONS` / `C4F_SLICE_ADDITIONS`): it joins the slice ONLY
 * through its own `STRUCT_ORACLE_SEEDS` entry, and an unpinned rider fails
 * closed and stays out. Riders today: `Select` closes over the newly seeded
 * ext enum `SelectItem` (the `Select::all()` sub-frame of
 * `read_query_tests.rs` NUMERIC bytes 10-15) but round C4k (task #2030,
 * prompt 277) BLOCKED it — its closure would push the slice graph longest
 * path / `SLICE_DEPTH_BUDGET` to 5, an owner budget decision — so it stays
 * OUT (`C4K_BLOCKED_TYPES` in `../c4k-seeds.ts`), while `ReadQuery` closes
 * over `Pagination` AND the still-unpinned
 * `Temporal` plus the unpinned skip predicates `Pagination::is_none` /
 * `Temporal::is_latest` and the unpinned default fn `default_select`, so it
 * stays OUT (its unseeded closure must not ride the C4j2 enum admissions
 * into the generated tables; this is exactly the +308/42064 drift of task
 * #2140).
 */
export const C4J2_SLICE_ADDITIONS: ReadonlySet<string> = new Set(['Pagination', 'SelectItem']);
