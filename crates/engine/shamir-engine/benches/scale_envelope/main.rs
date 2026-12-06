//! SCALE-ENVELOPE-1M (#2134): measured 1M-row scale envelope.
//!
//! Gated harness: dispatch-only. Without `SHAMIR_SCALE_ENVELOPE=1` the
//! binary prints one note line and exits 0 (never on a PR, never in the
//! per-PR matrix, never locally). CI only:
//!   cargo bench -p shamir-engine --bench scale_envelope
//!
//! WHY STANDALONE (NOT `bench_scale_tool::Harness`): Harness drives fixed
//! repeated iterations of a repeatable closure. This measurement is one-shot
//! and destructive: each fixture is loaded with N rows (default 1,000,000 —
//! minutes of writes), then MUTATED by concurrent writers and DDL (indexes
//! added, cardinality grows, backend state transitions across a physical
//! drop/reopen). A Harness iteration would need a fresh multi-GB fixture
//! reload per sample and would measure a different (already-indexed) table
//! state; statistics over such work would be meaningless — one record per phase.
//!
//! Phases over disk-backed (fjall_raw) fixtures, rows = N (env
//! `SHAMIR_SCALE_ENVELOPE_ROWS`, default 1,000,000; smaller = smoke run):
//!   load — N realistic rows (id/city/qty scalars, title text, vec: a
//!          dim-64 f32 embedding list).
//!   create_index:<family> — regular (hash, online), unique, sorted, fts,
//!                           functional, vector. Each reports the DDL build
//!                           time (the DDL ITSELF only — writer shutdown and
//!                           join excluded) AND the longest single-row write
//!                           stall seen by a concurrent writer. The writer is
//!                           PACED (env `SHAMIR_SCALE_ENVELOPE_WRITE_INTERVAL_MS`,
//!                           default 8 ms) and CAPPED (env
//!                           `SHAMIR_SCALE_ENVELOPE_WRITER_MAX_ROWS`, default
//!                           2000 successful rows per DDL phase): after the
//!                           cap the writer stops issuing writes while the
//!                           DDL continues — a regular index phase can no
//!                           longer accumulate millions of writes or gigabytes
//!                           of allocator peak. IDs stay globally unique across
//!                           writer phases (one shared monotonic sequence, no
//!                           retry loops).
//!   load:<cfg>            — a FRESH independently loaded fixture per
//!                           reopen configuration below.
//!   create_index:<cfg>    — the config's index build(s); as above.
//!   reopen:<cfg>          — current cardinality sample (`count_before`),
//!                           journal-writer termination via BOTH public seams
//!                           (`RepoInstance::shutdown_clean` AND
//!                           `RepoInstance::seed_stop_journal_writer`, awaited
//!                           before drop), drop, reopen, then a REAL table
//!                           read (builder query through `TableManager::read`,
//!                           must return a record) AND a count
//!                           (`counter().get()`); `count_after` must equal
//!                           `count_before`, be > 0, and the read must be
//!                           non-empty. Plus verification that every expected
//!                           index is present and `Ready` in the index2
//!                           registry (a `Failed`/degraded restore is a
//!                           FAILURE). `rows` is the cardinality at reopen
//!                           start, not load N.
//! Reopen configurations (each a fresh fixture, timed separately):
//!   fts_only              — ranked FTS: on restart it RESCANS the data
//!                           store to rebuild its BM25 statistics.
//!   functional_only       — functional: rebuild is a NO-OP (values derived
//!                           on demand; see functional_backend::rebuild).
//!   vector_only           — vector (dim 64): CAN rebuild HNSW on restart
//!                           (snapshot first, rebuild fallback). NOT rebuilt
//!                           identically to the others (own restart contract,
//!                           reported separately).
//!   fts_functional_vector — all three together on one fixture.
//! Vector rows cutoff (memory-based): dim-64 f32 embeddings are ~256 B of
//! payload plus the HNSW graph; SKIPPED above the 4M-row memory envelope.
//! ONLY the vector family itself is skipped (`vector_only` also skips its
//! reopen; `fts_functional_vector` still measures and verifies the other two
//! families on reopen and reports the vector skip line).
//!
//! Stall measurement semantics: the DDL window is recorded as a time
//! interval (opens immediately before the DDL future is first polled, closes
//! when it resolves/times out). For EVERY write ATTEMPT the issue time is
//! captured; on SUCCESSFUL completion the latency is accounted as a stall
//! sample iff the attempt interval [issued, completed] INTERSECTS the DDL
//! window — including attempts issued during the DDL but completing after it
//! ends, and attempts issued before the DDL started but completing inside
//! it. An early warm-up success alone never satisfies the overlap check.
//! `writer_rows` on a DDL phase = successful writes whose COMPLETION fell
//! INSIDE the DDL window (the stall-population size);
//! `writer_total_rows` = ALL successful writes of the phase (warm-up, in-
//! window, capped leftovers). `status=ok` requires at least one successful
//! completion inside the window; zero gives `status=no_stall_sample`, which
//! IS a failed measurement (nonzero exit) but is NOT an unsuccessful build:
//! when the DDL itself succeeded and the writer task had no errors the
//! fixture stays valid and dependent DDL/reopen phases proceed normally.
//!
//! Every phase is bounded by ONE absolute deadline
//! `SHAMIR_SCALE_ENVELOPE_PHASE_SECS` (default 1800) shared across EVERY
//! await in the phase (setup, writer-ready wait, cardinality sample, DDL,
//! writer stop/join, shutdown, reopen) via `timeout_at`. There is NO
//! post-deadline reap wait: if the writer task has not finished by the
//! single deadline it is aborted (nonblocking, never claimed "stopped") and
//! the phase is `status=timeout`. Any writer insert error, readiness-channel
//! closure/timeout, writer task panic/JoinError, or join timeout makes the
//! phase failed/timeout — never `ok` — and the fixture is DISCARDED (a
//! failed insert may have mutated storage). A fixture whose load or any
//! mutating phase errored/timed out is NEVER reused: remaining DDL phases on
//! it become `status=skipped reason=prior_ddl_failed` (or `load_failed`),
//! dropped, fresh fixtures only. Load failures/timeouts are failed phases
//! (`status=ok` always carries `reason=-`).
//!
//! Memory per phase: `peak_bytes` is `shamir_bench_utils::peak_mem` — the
//! allocator LIVE bytes watermark (NOT OS RSS); `peak_rss_kib` is the Linux
//! process high-water RSS from `/proc/self/status` (`VmHWM`), `unavailable`
//! on non-Linux. Both appear on every line and the aggregate.
//!
//! Machine-readable phase line (one per phase, stdout; every line carries
//! ALL fields):
//!   SCALE_PHASE phase=<p> family=<f|-> status=<ok|error|timeout|skipped| \
//!     no_stall_sample> rows=<n> writer_rows=<n> writer_total_rows=<n> \
//!     elapsed_ms=<n> rows_per_sec=<f> stall_max_ms=<f> peak_bytes=<n> \
//!     peak_rss_kib=<n|unavailable> reason=<r|->
//! A startup `SCALE_NOTE note=config` line prints rows, phase deadline,
//! write interval, writer cap and the vector envelope. The final
//! `phase=peak_mem` line reflects prior failures (`status=error reason=
//! run_failed` when any phase failed). Failure marking is centralized in the
//! record printer: any status other than `ok`/intentional `skipped` makes
//! the final exit NONZERO, so no phase error can accidentally exit 0. The
//! process exits NONZERO after printing all results if ANY phase failed,
//! timed out, lacked an in-window stall sample, or failed readiness; every
//! expected phase emits a line even after an early stop. Non-phase
//! diagnostics use the distinct prefixes `SCALE_NOTE` and `SCALE_ERROR`; the
//! `SCALE_PHASE` line stays authoritative.

mod build;
mod fixture;
mod model;
mod reopen;
mod writer;

use std::sync::atomic::AtomicU64;
use std::sync::Arc;

use self::build::{build_family, build_for, BuildOutcome};
use self::fixture::load_fixture;
use self::model::{
    env_u64, phase_bound, skipped_line, Run, DEFAULT_ROWS, VECTOR_DIM, VECTOR_MAX_ROWS,
};
use self::writer::{pace_from_env, WriterPace};

/// Real bench entry point: the tracked wrapper
/// `benches/durability/scale_envelope.rs` owns `fn main` and the peak
/// allocator installation, then dispatches here.
pub async fn run() {
    if std::env::var("SHAMIR_SCALE_ENVELOPE").as_deref() != Ok("1") {
        println!("skipping the scale-envelope harness; set SHAMIR_SCALE_ENVELOPE=1 to enable it");
        return;
    }
    let rows = env_u64("SHAMIR_SCALE_ENVELOPE_ROWS", DEFAULT_ROWS);
    let pace: WriterPace = pace_from_env();
    println!(
        "SCALE_NOTE note=config rows={rows} phase_secs={} \
         write_interval_ms={} writer_max_rows={} vector_max_rows={VECTOR_MAX_ROWS} \
         vector_dim={VECTOR_DIM}",
        phase_bound().as_secs(),
        pace.interval_ms,
        pace.max_rows,
    );
    let mut run = Run::new();

    // Main fixture: load once, then all six DDL families. After the FIRST
    // failed (errored/timed-out/writer-broken) family the fixture is dirty
    // and never reused: remaining families emit skipped records and the
    // fixture is dropped. `no_stall_sample` is a failed MEASUREMENT (nonzero
    // exit) but a successful BUILD — the fixture stays usable.
    let families = ["regular", "unique", "sorted", "fts", "functional", "vector"];
    let fixture = load_fixture(&mut run, "load", rows).await;
    let id_seq = Arc::new(AtomicU64::new(1_000_000_000));
    match &fixture {
        Some(fixture) => {
            let repo = &fixture.repo;
            let mut fixture_usable = true;
            for f in families {
                if !fixture_usable {
                    skipped_line(&mut run, "create_index", f, "prior_ddl_failed", 0);
                    continue;
                }
                // The vector cutoff is decided INSIDE build_family, from the
                // cardinality sampled AFTER writer readiness.
                let outcome = build_family(
                    &mut run,
                    repo,
                    "create_index",
                    f,
                    Some(build_for(f)),
                    Arc::clone(&id_seq),
                    pace.clone(),
                )
                .await;
                if outcome == BuildOutcome::Failed {
                    fixture_usable = false;
                }
            }
        }
        None => {
            // Dirty after partial work — never reused; dependents become
            // machine-readable skipped records.
            for f in families {
                skipped_line(&mut run, "create_index", f, "load_failed", 0);
            }
        }
    }
    drop(fixture);

    // Reopen configurations: fresh fixture each, separately reported;
    // failures never poison the others.
    reopen::reopen_config(&mut run, "fts_only", &["fts"], rows, pace.clone()).await;
    reopen::reopen_config(
        &mut run,
        "functional_only",
        &["functional"],
        rows,
        pace.clone(),
    )
    .await;
    reopen::reopen_config(&mut run, "vector_only", &["vector"], rows, pace.clone()).await;
    reopen::reopen_config(
        &mut run,
        "fts_functional_vector",
        &["fts", "functional", "vector"],
        rows,
        pace.clone(),
    )
    .await;

    // Aggregate: max per-phase allocator watermark; RSS is the process
    // high-water mark Linux tracks across the whole run. The aggregate
    // REFLECTS prior failures: a run with any failed phase reports
    // `status=error reason=run_failed` here too.
    let rss = match model::peak_rss_kib() {
        Some(kib) => kib.to_string(),
        None => "unavailable".to_string(),
    };
    let (status, reason) = if run.failed() {
        ("error", "run_failed")
    } else {
        ("ok", "-")
    };
    println!(
        "SCALE_PHASE phase=peak_mem family=- status={status} rows=0 writer_rows=0 \
         writer_total_rows=0 elapsed_ms=0 rows_per_sec=0 stall_max_ms=0 \
         peak_bytes={} peak_rss_kib={rss} reason={reason}",
        run.peak_max(),
    );
    // A successful exit must PROVE every required phase completed: nonzero
    // when any phase failed/timed out/had no in-window stall sample/failed
    // readiness. `no_stall_sample` is a failed measurement and exits nonzero
    // even though the fixture itself stayed valid.
    if run.failed() {
        std::process::exit(1);
    }
}
