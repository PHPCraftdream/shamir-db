//! Indexed mode (`SHAMIR_SCALE_ENVELOPE_MODE=indexed`): for each
//! configuration, in order — `regular`, `unique`, `sorted`, `fts`,
//! `functional`, `vector`, `all_families` (all six together) — a FRESH
//! fixture gets its configured indexes built on the EMPTY table
//! (`create_index_empty:<cfg>`: no concurrent writer, no stall window, DDL
//! time only; the fixture open and every DDL share ONE absolute phase
//! deadline), then N rows are loaded into the SAME indexed fixture through
//! the shared loader (`load_indexed:<cfg>`, route-tagged `@batch`/`@batch_tx`
//! when `SHAMIR_SCALE_ENVELOPE_LOADER` selects a batch route), then the existing robust
//! reopen logic runs (`reopen_indexed:<cfg>`). Indexes exist BEFORE the
//! load: this is the operator's "create indexes first" maintenance
//! measurement.
//!
//! Dependency rule: a failed or timed-out phase discards the fixture and
//! the dependent phases of THAT configuration emit
//! `skipped reason=prior_phase_failed`; every other configuration
//! still executes independently on its own fresh fixture.
//!
//! The vector cutoff (rows above the 4M-row memory envelope) is decided
//! BEFORE any DDL from the target N (the table is empty at decision time):
//! the `vector` configuration emits create/load/reopen skipped lines;
//! `all_families` skips ONLY the vector family's create line and its reopen
//! expectation — the other five families still create/load/reopen and the
//! vector skip line is still emitted.

use tokio::time::Instant;

use super::build::build_index_empty;
use super::fixture::{create_fixture, load_indexed};
use super::model::{loader_suffix, phase_bound, rec_zero, skipped_line, Run, VECTOR_MAX_ROWS};
use super::reopen;

/// Configuration order of the indexed mode: family tokens per configuration.
const CONFIGS: &[(&str, &[&str])] = &[
    ("regular", &["regular"]),
    ("unique", &["unique"]),
    ("sorted", &["sorted"]),
    ("fts", &["fts"]),
    ("functional", &["functional"]),
    ("vector", &["vector"]),
    (
        "all_families",
        &["regular", "unique", "sorted", "fts", "functional", "vector"],
    ),
];

/// One indexed configuration end-to-end on its own fresh fixture; failures
/// never poison the other configurations.
async fn indexed_config(run: &mut Run, cfg: &str, families: &[&str], rows: u64) {
    let empty_phase = format!("create_index_empty:{cfg}");
    // The load phase is ROUTE-TAGGED by the selected loader (`@batch` /
    // `@batch_tx`); the empty-first DDL and reopen phase names are unchanged.
    let load_phase = format!("load_indexed:{cfg}{}", loader_suffix());
    let reopen_phase = format!("reopen_indexed:{cfg}");
    // Vector cutoff from the CONFIGURED rows (the table is empty here).
    let cut = families.contains(&"vector") && rows > VECTOR_MAX_ROWS;

    // Phase 1: fresh fixture + the configuration's DDL(s) on the EMPTY
    // table, ALL under ONE absolute deadline.
    let deadline = Instant::now() + phase_bound();
    let _ = shamir_bench_utils::peak_mem::reset();
    let fixture = match create_fixture(&empty_phase, deadline).await {
        Ok(f) => f,
        Err((status, reason)) => {
            rec_zero(run, &empty_phase, "-", status, reason);
            skipped_line(run, &load_phase, "-", "prior_phase_failed", 0);
            skipped_line(run, &reopen_phase, "-", "prior_phase_failed", 0);
            return;
        }
    };
    let mut expected: Vec<&str> = Vec::new();
    let mut usable = true;
    for f in families {
        if cut && *f == "vector" {
            skipped_line(run, &empty_phase, f, "rows_above_vector_envelope", rows);
            continue;
        }
        if !usable {
            skipped_line(run, &empty_phase, f, "prior_phase_failed", 0);
            continue;
        }
        if build_index_empty(run, &fixture.repo, &empty_phase, f, 0, deadline)
            .await
            .is_some()
        {
            expected.push(f);
        } else {
            usable = false;
        }
    }
    if !usable {
        skipped_line(run, &load_phase, "-", "prior_phase_failed", 0);
        skipped_line(run, &reopen_phase, "-", "prior_phase_failed", 0);
        drop(fixture);
        return;
    }
    if cut && expected.is_empty() {
        // vector-only configuration above the envelope: all three phases
        // skip (the create skip line was already printed above).
        skipped_line(
            run,
            &load_phase,
            "vector",
            "rows_above_vector_envelope",
            rows,
        );
        skipped_line(
            run,
            &reopen_phase,
            "vector",
            "rows_above_vector_envelope",
            rows,
        );
        drop(fixture);
        return;
    }
    if cut {
        // all_families above the envelope: only the vector family skips its
        // reopen expectation; the other five still load and reopen.
        skipped_line(
            run,
            &reopen_phase,
            "vector",
            "rows_above_vector_envelope",
            rows,
        );
    }
    // Phase 2: load N rows into the SAME indexed fixture (shared loader;
    // rows/sec, allocator peak and RSS on the record; partial count on
    // timeout).
    if !load_indexed(run, &load_phase, &fixture, rows).await {
        skipped_line(run, &reopen_phase, "-", "prior_phase_failed", 0);
        drop(fixture);
        return;
    }
    // Phase 3: the existing reopen logic; every expected index must come
    // back Ready (classic families via their dedicated existence checks,
    // index2 families via the registry).
    reopen::reopen_existing(run, &reopen_phase, fixture, &expected).await;
}

/// The indexed mode: one fresh fixture per configuration, in order.
pub async fn run_indexed(run: &mut Run, rows: u64) {
    for (cfg, families) in CONFIGS {
        indexed_config(run, cfg, families, rows).await;
    }
}
