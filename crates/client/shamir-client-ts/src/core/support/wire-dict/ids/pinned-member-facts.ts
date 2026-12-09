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
 * `read_query_tests.rs` NUMERIC bytes 10-15); round C4k first BLOCKED it on
 * the depth budget and then ADMITTED it once the owner decision moved the
 * derived `SLICE_DEPTH_BUDGET` from 4 to 5 (seeded in
 * `STRUCT_ORACLE_SEEDS`). Round C4k remainder: `ReadQuery` is ADMITTED too —
 * the oracle f1ec38025 pins its full reached shape (smallest 15 B / nested
 * 56 B / full 162 B NUMERIC and the 432 B NAMED frame, with the `Temporal`
 * ext enum, the `Pagination::is_none` / `Temporal::is_latest` / `is_false`
 * skip predicates and the `default_select` fn all byte-pinned by that
 * frame) — and `QueryResult` joins with the `std::ops::Not::not` skip
 * predicate, the exact `Option<Vec<u64>>` versions form and the base58
 * `op_id` (all pinned by `query_result_tests.rs` 44-279), closing
 * `Pagination`'s own slice closure.
 */
export const C4J2_SLICE_ADDITIONS: ReadonlySet<string> = new Set(['Pagination', 'SelectItem']);
