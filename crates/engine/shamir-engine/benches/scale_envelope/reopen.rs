//! Reopen configurations for the SCALE-ENVELOPE-1M bench: a FRESH
//! independently loaded fixture per configuration, the configuration's DDL
//! build(s) (fixture discarded after any FAILED one; `no_stall_sample`
//! keeps it valid), then the reopen phase.
//!
//! The reopen phase's ONE absolute deadline covers EVERY await below: the
//! pre-shutdown cardinality sample (`count_before`), the journal-writer
//! termination via BOTH public seams — `RepoInstance::shutdown_clean`
//! (remaining budget) AND `RepoInstance::seed_stop_journal_writer`, awaited
//! before drop — the drop/reopen, the real table read, the count, and the
//! index2 registry verification. `count_after` must equal `count_before`,
//! `count_after` must be > 0, and the real read must be non-empty (the load
//! target is nonzero). A shutdown failure/timeout means no reuse.

use std::sync::atomic::AtomicU64;
use std::sync::Arc;
use std::time::Instant as StdInstant;

use tokio::time::timeout_at;
// Deadlines use Tokio's `Instant` (required by `timeout_at`); StdInstant = std.
use tokio::time::Instant;

use super::build::{build_family, build_for, expect_ready, index_name, BuildOutcome};
use super::fixture::{current_rows, load_fixture, readiness_read, Fixture};
use super::model::TABLE;
use super::model::{skipped_line, PhaseRecord, Run};
use super::writer::WriterPace;

/// One reopen configuration end-to-end. Failures never poison the other
/// configurations; a vector cutoff skips only the vector expectations.
pub async fn reopen_config(
    run: &mut Run,
    cfg: &str,
    families: &[&str],
    rows: u64,
    pace: WriterPace,
) {
    let Some(fixture) = load_fixture(run, &format!("load:{cfg}"), rows).await else {
        for f in families {
            skipped_line(run, "create_index", &format!("{cfg}:{f}"), "load_failed", 0);
        }
        skipped_line(run, &format!("reopen:{cfg}"), "-", "load_failed", 0);
        return;
    };
    let id_seq = Arc::new(AtomicU64::new(1_000_000_000));
    let mut expected: Vec<&str> = Vec::new();
    let mut fixture_usable = true;
    let mut vector_skipped = false;
    for f in families {
        if !fixture_usable {
            skipped_line(
                run,
                "create_index",
                &format!("{cfg}:{f}"),
                "prior_ddl_failed",
                0,
            );
            continue;
        }
        // The vector cutoff is decided INSIDE build_family — no precheck.
        // `no_stall_sample` is a failed measurement but a successful build:
        // the DDL completed and the writer had no errors, so the fixture
        // stays valid and the family keeps its reopen expectation.
        let outcome = build_family(
            run,
            &fixture.repo,
            "create_index",
            &format!("{cfg}:{f}"),
            Some(build_for(f)),
            Arc::clone(&id_seq),
            pace.clone(),
        )
        .await;
        match outcome {
            BuildOutcome::Ok | BuildOutcome::NoStallSample => expected.push(f),
            BuildOutcome::Skipped => vector_skipped = true,
            BuildOutcome::Failed => fixture_usable = false,
        }
    }
    if !fixture_usable {
        skipped_line(run, &format!("reopen:{cfg}"), "-", "prior_ddl_failed", 0);
        drop(fixture);
        return;
    }
    if vector_skipped && expected.is_empty() {
        // vector_only above the memory envelope: the restart measurement
        // itself is skipped (combined configs still reopen/verify the
        // non-vector families; the vector skip line was already printed by
        // build_family).
        skipped_line(
            run,
            &format!("reopen:{cfg}"),
            "-",
            "rows_above_vector_envelope",
            0,
        );
        drop(fixture);
        return;
    }
    // Reopen phase: shared driver (also used by indexed mode's
    // `reopen_indexed:<cfg>`); the ONE absolute deadline inside covers
    // EVERY await below.
    reopen_existing(run, &format!("reopen:{cfg}"), fixture, &expected).await;
}

/// The reopen phase driver, shared by the all-mode `reopen:<cfg>`
/// configurations and the indexed `reopen_indexed:<cfg>`: `phase` is the
/// full phase label used in the record AND the SCALE_ERROR/SCALE_NOTE
/// lines, `fixture` is an already-built fixture (fresh-loaded with the
/// configuration's DDLs applied), `expected` the family tokens whose index
/// must be present and usable after the reopen.
///
/// The ONE absolute deadline covers EVERY await below: the
/// pre-shutdown cardinality sample (`count_before`), the journal-writer
/// termination via BOTH public seams — `RepoInstance::shutdown_clean`
/// (remaining budget) AND `RepoInstance::seed_stop_journal_writer`, awaited
/// before drop — the drop/reopen, the real table read, the count, and the
/// index verification. `count_after` must equal `count_before`,
/// `count_after` must be > 0, and the real read must be non-empty. A
/// shutdown failure/timeout means no reuse.
pub async fn reopen_existing(run: &mut Run, phase: &str, fixture: Fixture, expected: &[&str]) {
    let deadline = Instant::now() + super::model::phase_bound();
    let _ = shamir_bench_utils::peak_mem::reset();
    let started = StdInstant::now();
    let Fixture { _dir, repo } = fixture;
    let path = _dir.path().to_path_buf();
    let reopened = timeout_at(deadline, async {
        // Cardinality at reopen start (`count_before`); a fetch failure
        // FAILS the phase, no default.
        let mgr0 = repo.get_table(TABLE).await.map_err(|e| {
            println!("SCALE_ERROR phase={phase} error=get_table {e}");
            "get_table_failed"
        })?;
        let count_before = current_rows(&mgr0).await.map_err(|e| {
            println!("SCALE_ERROR phase={phase} error={e}");
            "cardinality_read_failed"
        })?;
        // The direct inserts only bump the in-memory counter: persist it so
        // the count after reopen is comparable (the seed path does the same).
        mgr0.counter().persist().await.map_err(|e| {
            println!("SCALE_ERROR phase={phase} error=counter_persist {e}");
            "counter_persist_failed"
        })?;
        drop(mgr0);
        // Await journal-writer termination via BOTH public seams, budgeted
        // by the SAME absolute deadline. `shutdown_clean` alone does not
        // await the journal writer; `seed_stop_journal_writer` does.
        let budget = deadline.saturating_duration_since(Instant::now());
        if let Err(e) = repo.shutdown_clean(budget).await {
            println!("SCALE_ERROR phase={phase} error=shutdown_clean {e}");
            return Err("shutdown_clean_failed");
        }
        if let Err(e) = repo.seed_stop_journal_writer().await {
            println!("SCALE_ERROR phase={phase} error=seed_stop_journal_writer {e}");
            return Err("journal_writer_stop_failed");
        }
        drop(repo);
        let repo = super::fixture::open(path).await.map_err(|e| {
            println!("SCALE_ERROR phase={phase} error={e}");
            "reopen_failed"
        })?;
        // Readiness proof: a REAL table read AND a count.
        let mgr = repo.get_table(TABLE).await.map_err(|e| {
            println!("SCALE_ERROR phase={phase} error=get_table {e}");
            "get_table_failed"
        })?;
        let read_count = readiness_read(&mgr).await.map_err(|e| {
            println!("SCALE_ERROR phase={phase} error={e}");
            "read_failed"
        })?;
        let count_after = current_rows(&mgr).await.map_err(|e| {
            println!("SCALE_ERROR phase={phase} error={e}");
            "count_read_failed"
        })?;
        if count_after != count_before {
            println!(
                "SCALE_ERROR phase={phase} error=count_mismatch \
                 count_before={count_before} count_after={count_after}"
            );
            return Err("count_mismatch");
        }
        if count_after == 0 {
            println!(
                "SCALE_ERROR phase={phase} error=empty_after_reopen \
                 count_before={count_before}"
            );
            return Err("empty_after_reopen");
        }
        if read_count == 0 {
            println!(
                "SCALE_ERROR phase={phase} error=empty_read_on_nonempty_table \
                 count={count_after}"
            );
            return Err("empty_read");
        }
        // Verify every expected index of THIS configuration is present,
        // `Ready`, not degraded `Failed`. Index2 families go through the
        // index2 registry; classic (regular/unique/sorted) indexes have
        // their own dedicated public existence checks (they never enter
        // the index2 registry).
        let descs = mgr.index2_registry().all_descriptors().await;
        for f in expected {
            let present = match *f {
                "regular" => mgr.index_exists("by_city").await,
                "unique" => mgr.unique_index_exists("by_id").await,
                "sorted" => mgr.sorted_index_exists("by_qty_sorted").await,
                _ => descs.iter().any(|d| expect_ready(d, f)),
            };
            if !present {
                let name_present = descs.iter().any(|d| d.name == index_name(f));
                println!(
                    "SCALE_ERROR phase={phase} error=index_not_ready \
                     family={f} name_present={name_present}"
                );
                return Err("index_not_ready");
            }
        }
        println!(
            "SCALE_NOTE phase={phase} note=ready count={count_after} \
             read_records={read_count}"
        );
        Ok((repo, count_before))
    })
    .await;
    let reopened = match reopened {
        Ok(p) => p,
        Err(_) => Err("reopen_timeout"),
    };
    let elapsed = started.elapsed();
    let (status, reason, reopen_rows) = match reopened {
        Ok((repo, count)) => {
            drop(repo);
            drop(_dir);
            ("ok", "-", count)
        }
        Err(e) => (
            if e == "reopen_timeout" {
                "timeout"
            } else {
                "error"
            },
            e,
            0,
        ),
    };
    run.record(PhaseRecord {
        phase,
        family: "-",
        status,
        rows: reopen_rows,
        writer_rows: 0,
        writer_total_rows: 0,
        elapsed,
        rows_per_sec: 0.0,
        stall_max_ms: 0.0,
        reason,
    });
}
