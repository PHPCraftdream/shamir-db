//! Fixture lifecycle for the SCALE-ENVELOPE-1M bench: realistic row shape,
//! fixture open/create, live cardinality, the readiness read, and the
//! bounded load phase.
//!
//! Fixture setup/seeding is SPLIT so every mode shares one loader: a fresh
//! fixture is opened under an externally supplied absolute deadline
//! (`create_fixture`), and the setup + insertion loop + phase record live in
//! one `load_rows` used by `load_fixture` (all mode: `load`, `load:<cfg>`)
//! and `load_indexed` (indexed mode: `load_indexed:<cfg>` on an
//! already-indexed fixture).
//!
//! Scan paths are DISTINCT and documented as such: the list scans
//! (`scan_all_rows`) enumerate through `TableManager::list_stream(1000)` —
//! the read path of the sorted/index2 backfills and the update/delete
//! fallback — while the snapshot scans (`scan_snapshot_rows`) enumerate
//! through the public `TableManager::mvcc_snapshot_stream(batch,
//! at_version)` (a `None`-when-no-MVCC wrapper around
//! `MvccStore::snapshot_stream`); that MVCC snapshot stream is what the
//! REGULAR online index build reads directly (phase-A backfill,
//! `write_domain_online_index.rs`). `list_stream` is NOT claimed to be the
//! regular online-build path.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant as StdInstant};

use futures::StreamExt;
use shamir_engine::query::filter::eval_context::FilterContext;
use shamir_engine::repo::{BoxRepoFactory, RepoInstance};
use shamir_engine::table::record_cow::RecordCow;
use shamir_engine::table::{TableConfig, TableManager};
use shamir_query_builder::query::Query;
use shamir_types::core::interner::{InternerKey, TouchInd};
use shamir_types::types::common::{new_map, new_map_wc};
use shamir_types::types::value::InnerValue;
use tempfile::TempDir;
use tokio::time::timeout_at;
// Deadlines use Tokio's `Instant` (required by `timeout_at`); StdInstant = std.
use tokio::time::Instant;

use super::model::{phase_bound, PhaseRecord, Run, TABLE, VECTOR_DIM};

/// Retries when opening an existing (fjall) store path; a fresh tempdir
/// normally opens first try.
const REOPEN_RETRIES: usize = 10;

/// Row i: several scalar fields, a text field for FTS, a functional-index
/// field (`city`, `lower`) and a dim-64 f32 embedding list for the vector
/// family.
pub fn row(
    i: u64,
    id_key: u64,
    city_key: u64,
    title_key: u64,
    qty_key: u64,
    vec_key: u64,
) -> InnerValue {
    let mut m = new_map_wc(5);
    m.insert(InternerKey::new(id_key), InnerValue::Int(i as i64));
    m.insert(
        InternerKey::new(city_key),
        InnerValue::Str(format!("city{}", i % 100)),
    );
    m.insert(
        InternerKey::new(title_key),
        InnerValue::Str(format!("document about topic {}", i % 1000)),
    );
    m.insert(
        InternerKey::new(qty_key),
        InnerValue::Int((i % 1000) as i64),
    );
    let embedding: Vec<InnerValue> = (0..VECTOR_DIM)
        .map(|d| InnerValue::F64((i as f64 + f64::from(d)).sin()))
        .collect();
    m.insert(InternerKey::new(vec_key), InnerValue::List(embedding));
    InnerValue::Map(m)
}

pub async fn key_ids(mgr: &TableManager) -> [u64; 5] {
    let interner = mgr.interner().get().await.unwrap();
    let id_of = |name: &str| match interner.touch_ind(name).unwrap() {
        TouchInd::Exists(k) | TouchInd::New(k) => k.id(),
    };
    [
        id_of("id"),
        id_of("city"),
        id_of("title"),
        id_of("qty"),
        id_of("vec"),
    ]
}

pub struct Fixture {
    pub _dir: TempDir,
    pub repo: RepoInstance,
}

pub async fn open(path: std::path::PathBuf) -> Result<RepoInstance, String> {
    let mut last_err = None;
    for _ in 0..REOPEN_RETRIES {
        match RepoInstance::from_factory(
            "scale_envelope".into(),
            BoxRepoFactory::fjall_raw(path.clone()),
            vec![TableConfig::new(TABLE.to_string())],
        )
        .await
        {
            Ok(r) => return Ok(r),
            Err(e) => last_err = Some(format!("{e}")),
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Err(format!(
        "open failed after {REOPEN_RETRIES} retries: {:?}",
        last_err
    ))
}

async fn make_fixture() -> Result<Fixture, String> {
    let dir = tempfile::tempdir().map_err(|e| format!("tempdir failed: {e}"))?;
    let repo = open(dir.path().to_path_buf()).await?;
    let permit = repo
        .write_domain()
        .admit()
        .await
        .map_err(|e| format!("admit failed: {e}"))?;
    repo.add_table_admitted(TableConfig::new(TABLE.to_string()), &permit)
        .await
        .map_err(|e| format!("add_table failed: {e}"))?;
    drop(permit);
    Ok(Fixture { _dir: dir, repo })
}

/// Fresh fixture under an EXTERNAL absolute deadline (shared with the phase
/// it belongs to, e.g. the whole `create_index_empty:<cfg>` phase). Prints
/// the same SCALE_ERROR on open failure as the previous inline path.
pub async fn create_fixture(
    phase: &str,
    deadline: Instant,
) -> Result<Fixture, (&'static str, &'static str)> {
    match timeout_at(deadline, make_fixture()).await {
        Ok(Ok(f)) => Ok(f),
        Ok(Err(e)) => {
            println!("SCALE_ERROR phase={phase} error={e}");
            Err(("error", "fixture_open_failed"))
        }
        Err(_) => Err(("timeout", "fixture_open_timeout")),
    }
}

/// Current table cardinality (live count, not the stale load N); errors propagate.
pub async fn current_rows(mgr: &TableManager) -> Result<u64, String> {
    mgr.counter()
        .get()
        .await
        .map_err(|e| format!("counter read failed: {e}"))
}

/// REAL table read via public `TableManager::read` (builder query, one
/// record); returns records read, propagating errors.
pub async fn readiness_read(mgr: &TableManager) -> Result<usize, String> {
    let interner = mgr
        .interner()
        .get()
        .await
        .map_err(|e| format!("interner read failed: {e}"))?;
    let refs = new_map();
    let ctx = FilterContext::new(interner, &refs);
    let q = Query::from(TABLE).limit(1).build();
    let result = mgr
        .read(&q, &ctx)
        .await
        .map_err(|e| format!("read failed: {e}"))?;
    Ok(result.records.len())
}

/// One load phase record (and its SCALE_ERROR on failure): shared by the
/// all-mode `load` / `load:<cfg>` phases and the indexed `load_indexed:<cfg>`.
/// `status=ok` always carries `reason=-`.
fn record_load(
    run: &mut Run,
    phase: &str,
    target_rows: u64,
    status: &str,
    reason: &str,
    elapsed: Duration,
    loaded: u64,
) {
    if status != "ok" {
        println!(
            "SCALE_ERROR phase={phase} status={status} inserted={loaded} \
             target_rows={target_rows} reason={reason}"
        );
    }
    run.record(PhaseRecord {
        phase,
        family: "-",
        status,
        rows: loaded,
        writer_rows: 0,
        writer_total_rows: 0,
        elapsed,
        rows_per_sec: if status == "ok" {
            loaded as f64 / elapsed.as_secs_f64().max(1e-9)
        } else {
            0.0
        },
        stall_max_ms: 0.0,
        reason,
    });
}

/// THE loader logic, shared by every load phase: setup (get_table + interner
/// keys) and the insertion loop under ONE fresh absolute deadline (timeout
/// result inspected). Returns true iff `status=ok`; the fixture is dirty
/// otherwise and never reused by the caller.
async fn load_rows(
    run: &mut Run,
    phase: &str,
    fixture: &Fixture,
    deadline: Instant,
    started: StdInstant,
    rows: u64,
) -> (bool, f64) {
    let setup = timeout_at(deadline, async {
        let mgr = fixture.repo.get_table(TABLE).await.ok()?;
        let keys = key_ids(&mgr).await;
        Some((mgr, keys))
    })
    .await;
    let ms = |d: Duration| d.as_secs_f64() * 1e3;
    let (mgr, keys) = match setup {
        Ok(Some(pair)) => pair,
        Ok(None) => {
            let e = started.elapsed();
            record_load(run, phase, rows, "error", "table_setup_failed", e, 0);
            return (false, ms(e));
        }
        Err(_) => {
            let e = started.elapsed();
            record_load(run, phase, rows, "timeout", "table_setup_timeout", e, 0);
            return (false, ms(e));
        }
    };
    let [id_key, city_key, title_key, qty_key, vec_key] = keys;
    let inserted = Arc::new(AtomicU64::new(0));
    let load_errors = Arc::new(AtomicU64::new(0));
    let insertion_done = timeout_at(deadline, async {
        for i in 0..rows {
            match mgr
                .insert(&row(i, id_key, city_key, title_key, qty_key, vec_key))
                .await
            {
                Ok(_) => {
                    inserted.fetch_add(1, Ordering::Relaxed);
                }
                Err(e) => {
                    load_errors.fetch_add(1, Ordering::Relaxed);
                    println!("SCALE_ERROR phase={phase} row={i} error={e}");
                    break;
                }
            }
        }
    })
    .await;
    let loaded = inserted.load(Ordering::Relaxed);
    let errors = load_errors.load(Ordering::Relaxed);
    // The absolute-deadline timeout is INSPECTED, not ignored: `Elapsed`
    // means the insertion loop was dropped mid-flight at the phase bound.
    let timed_out = insertion_done.is_err();
    let status = if errors > 0 {
        "error"
    } else if timed_out || loaded < rows {
        "timeout"
    } else {
        "ok"
    };
    // `ok` must carry `reason=-`; only incomplete/timeout loads report
    // `load_incomplete` (errors above already carry their specific reason).
    let reason = if status == "ok" {
        "-"
    } else {
        "load_incomplete"
    };
    let elapsed = started.elapsed();
    record_load(run, phase, rows, status, reason, elapsed, loaded);
    (status == "ok", elapsed.as_secs_f64() * 1e3)
}

/// Load N rows into a fresh fixture under ONE absolute deadline covering
/// open, setup and the insertion loop. Returns None on timeout/error
/// (fixture dirty; never reused). `status=ok` always carries `reason=-`;
/// incomplete/error loads are failed phases.
pub async fn load_fixture(run: &mut Run, phase: &str, rows: u64) -> Option<Fixture> {
    load_fixture_timed(run, phase, rows).await.0
}

/// Same load as `load_fixture`, but ALSO returns the load phase record's own
/// elapsed duration in (fractional) milliseconds — the scaling summary uses
/// that record duration, never a separate outer timer.
pub async fn load_fixture_timed(run: &mut Run, phase: &str, rows: u64) -> (Option<Fixture>, f64) {
    let deadline = Instant::now() + phase_bound();
    let _ = shamir_bench_utils::peak_mem::reset();
    let started = StdInstant::now();
    let fixture = match create_fixture(phase, deadline).await {
        Ok(f) => f,
        Err((status, reason)) => {
            let elapsed = started.elapsed();
            record_load(run, phase, rows, status, reason, elapsed, 0);
            return (None, elapsed.as_secs_f64() * 1e3);
        }
    };
    let (ok, load_ms) = load_rows(run, phase, &fixture, deadline, started, rows).await;
    if ok {
        (Some(fixture), load_ms)
    } else {
        (None, load_ms)
    }
}

/// Indexed mode: load N rows into an EXISTING (already-indexed) fixture with
/// the SAME loader logic, its own ONE absolute deadline (started HERE, at
/// load-phase entry) and ONE allocator peak reset. Returns true iff
/// `status=ok`.
pub async fn load_indexed(run: &mut Run, phase: &str, fixture: &Fixture, rows: u64) -> bool {
    let deadline = Instant::now() + phase_bound();
    let _ = shamir_bench_utils::peak_mem::reset();
    let started = StdInstant::now();
    load_rows(run, phase, fixture, deadline, started, rows)
        .await
        .0
}

/// List-scan enumeration of EVERY row through the PUBLIC streaming read API
/// `TableManager::list_stream(1000)` — the read path the SORTED/INDEX2
/// backfills and the update/delete fallback use. This is NOT the regular
/// online build's read path: the regular online index build reads the MVCC
/// snapshot stream directly (see `scan_snapshot_rows` and
/// `write_domain_online_index.rs` phase-A backfill). Counts rows AND encoded
/// bytes (`RecordCow::Borrowed` bytes, or `Owned` re-encoded via
/// `InnerValue::to_bytes`). No production visibility change. The row count
/// MUST equal `expected` (a mismatch fails the phase). Bytes are reported on
/// a machine-readable `SCALE_NOTE note=scan_bytes` line (the standard
/// `SCALE_PHASE` line stays authoritative for rows/elapsed). ONLY the
/// enumeration is timed (the timer starts after `get_table`); on success the
/// fractional milliseconds are returned.
pub async fn scan_all_rows(
    run: &mut Run,
    phase: &str,
    repo: &RepoInstance,
    expected: u64,
    deadline: Instant,
) -> Option<f64> {
    let _ = shamir_bench_utils::peak_mem::reset();
    let prepared = timeout_at(deadline, async {
        repo.get_table(TABLE)
            .await
            .map_err(|e| format!("get_table {e}"))
    })
    .await;
    let mgr = match prepared {
        Ok(Ok(m)) => m,
        Ok(Err(e)) => {
            println!("SCALE_ERROR phase={phase} error={e}");
            record_scan(run, phase, "error", "scan_failed", 0, 0.0);
            return None;
        }
        Err(_) => {
            record_scan(run, phase, "timeout", "scan_timeout", 0, 0.0);
            return None;
        }
    };
    let started = StdInstant::now();
    let scan = timeout_at(deadline, async {
        let mut stream = mgr.list_stream(1000);
        let mut rows = 0u64;
        let mut bytes = 0u64;
        while let Some(batch) = stream.next().await {
            let batch = batch.map_err(|e| format!("stream batch {e}"))?;
            for (_id, cow) in batch {
                let n = match cow {
                    RecordCow::Borrowed(b) => b.len() as u64,
                    RecordCow::Owned(v) => {
                        v.to_bytes().map_err(|e| format!("encode {e}"))?.len() as u64
                    }
                };
                bytes += n;
                rows += 1;
            }
        }
        Ok::<(u64, u64), String>((rows, bytes))
    })
    .await;
    let elapsed = started.elapsed();
    let ms = elapsed.as_secs_f64() * 1e3;
    match scan {
        Ok(Ok((rows, bytes))) if rows == expected => {
            println!("SCALE_NOTE note=scan_bytes phase={phase} rows={rows} bytes={bytes}");
            record_scan(run, phase, "ok", "-", rows, ms);
            Some(ms)
        }
        Ok(Ok((rows, bytes))) => {
            println!(
                "SCALE_ERROR phase={phase} error=row_count_mismatch \
                 counted={rows} expected={expected} bytes={bytes}"
            );
            record_scan(run, phase, "error", "row_count_mismatch", rows, ms);
            None
        }
        Ok(Err(e)) => {
            println!("SCALE_ERROR phase={phase} error={e}");
            record_scan(run, phase, "error", "scan_failed", 0, ms);
            None
        }
        Err(_) => {
            record_scan(run, phase, "timeout", "scan_timeout", 0, ms);
            None
        }
    }
}

/// Snapshot scan of EVERY row through the PUBLIC read-only MVCC stream
/// `TableManager::mvcc_snapshot_stream(batch, at_version)` (read_only_views
/// wrapper; `None` iff the table has no attached `MvccStore`) — the exact
/// API the REGULAR online index build's phase-A backfill reads. The scan
/// version is captured as the attached store's `current_committed_version()`
/// (the gate's `last_committed`, NOT the durable watermark); batch = 1000.
/// Each stream item is raw `(Bytes, Bytes)` — the value `Bytes` length is
/// summed as bytes; one row per item. The row count MUST equal `expected`.
/// Only the enumeration is timed. `None` on failure.
pub async fn scan_snapshot_rows(
    run: &mut Run,
    phase: &str,
    repo: &RepoInstance,
    expected: u64,
) -> Option<f64> {
    let deadline = Instant::now() + phase_bound();
    let _ = shamir_bench_utils::peak_mem::reset();
    let prepared = timeout_at(deadline, async {
        let mgr = repo
            .get_table(TABLE)
            .await
            .map_err(|e| format!("get_table {e}"))?;
        let mvcc = mgr
            .mvcc_store()
            .ok_or_else(|| "mvcc_store_unavailable".to_string())?;
        Ok::<_, String>((mgr, mvcc.current_committed_version()))
    })
    .await;
    let (mgr, version) = match prepared {
        Ok(Ok(pair)) => pair,
        Ok(Err(e)) => {
            println!("SCALE_ERROR phase={phase} error={e}");
            record_scan(run, phase, "error", "snapshot_scan_failed", 0, 0.0);
            return None;
        }
        Err(_) => {
            record_scan(run, phase, "timeout", "snapshot_scan_timeout", 0, 0.0);
            return None;
        }
    };
    // The timer starts BEFORE the stream is opened: opening collects the
    // overlay winners eagerly, which is part of the cost measured here. The
    // stream is created outside the timed future so its borrow of `mgr`
    // outlives it; `None` iff the table has no attached `MvccStore`.
    let started = StdInstant::now();
    let stream = match mgr.mvcc_snapshot_stream(1000, version) {
        Some(stream) => stream,
        None => {
            println!("SCALE_ERROR phase={phase} error=mvcc_snapshot_stream_unavailable");
            record_scan(run, phase, "error", "snapshot_scan_failed", 0, 0.0);
            return None;
        }
    };
    let scan = timeout_at(deadline, async {
        let mut stream = std::pin::pin!(stream);
        let mut rows = 0u64;
        let mut bytes = 0u64;
        while let Some(batch) = stream.next().await {
            let batch = batch.map_err(|e| format!("snapshot batch {e}"))?;
            for (_id, value) in batch {
                bytes += value.len() as u64;
                rows += 1;
            }
        }
        Ok::<(u64, u64), String>((rows, bytes))
    })
    .await;
    let elapsed = started.elapsed();
    let ms = elapsed.as_secs_f64() * 1e3;
    match scan {
        Ok(Ok((rows, bytes))) if rows == expected => {
            println!(
                "SCALE_NOTE note=scan_bytes phase={phase} rows={rows} bytes={bytes} \
                 at_version={version} source=mvcc_snapshot_stream"
            );
            record_scan(run, phase, "ok", "-", rows, ms);
            Some(ms)
        }
        Ok(Ok((rows, bytes))) => {
            println!(
                "SCALE_ERROR phase={phase} error=row_count_mismatch \
                 counted={rows} expected={expected} bytes={bytes} at_version={version}"
            );
            record_scan(run, phase, "error", "row_count_mismatch", rows, ms);
            None
        }
        Ok(Err(e)) => {
            println!("SCALE_ERROR phase={phase} error={e}");
            record_scan(run, phase, "error", "snapshot_scan_failed", 0, ms);
            None
        }
        Err(_) => {
            record_scan(run, phase, "timeout", "snapshot_scan_timeout", 0, ms);
            None
        }
    }
}

/// Print the machine-readable overlay-depth note via the PUBLIC
/// `TableManager::mvcc_store()` handle (`overlay_len()`):
/// `SCALE_NOTE note=overlay_len phase=<p> n=<rows> overlay_len=<m>`.
/// `None` (and a `SCALE_ERROR`) iff the MVCC seam is inaccessible — that is
/// a FAILED phase for the caller: every failure path (get_table error,
/// deadline expiry, missing `MvccStore`) also emits a standard failing phase
/// RECORD via `record_scan`, which marks `Run` failed. `get_table` is
/// wrapped in `timeout_at(deadline, ...)` — never an unbounded await.
pub async fn overlay_len_note(
    run: &mut Run,
    repo: &RepoInstance,
    phase: &str,
    n: u64,
    deadline: Instant,
) -> Option<usize> {
    let prepared = timeout_at(deadline, async {
        repo.get_table(TABLE)
            .await
            .map_err(|e| format!("get_table {e}"))
    })
    .await;
    let mgr = match prepared {
        Ok(Ok(m)) => m,
        Ok(Err(e)) => {
            println!("SCALE_ERROR phase={phase} error={e}");
            record_scan(run, phase, "error", "scan_failed", 0, 0.0);
            return None;
        }
        Err(_) => {
            record_scan(run, phase, "timeout", "scan_timeout", 0, 0.0);
            return None;
        }
    };
    match mgr.mvcc_store() {
        Some(mvcc) => {
            let len = mvcc.overlay_len();
            println!("SCALE_NOTE note=overlay_len phase={phase} n={n} overlay_len={len}");
            Some(len)
        }
        None => {
            println!("SCALE_ERROR phase={phase} error=mvcc_store_unavailable");
            record_scan(run, phase, "error", "mvcc_store_unavailable", 0, 0.0);
            None
        }
    }
}

/// Shared scan phase record: rows, elapsed (fractional ms), memory metrics.
fn record_scan(run: &mut Run, phase: &str, status: &str, reason: &str, rows: u64, ms: f64) {
    run.record(PhaseRecord {
        phase,
        family: "-",
        status,
        rows,
        writer_rows: 0,
        writer_total_rows: 0,
        elapsed: Duration::from_secs_f64(ms / 1e3),
        rows_per_sec: if status == "ok" && ms > 0.0 {
            rows as f64 / (ms / 1e3)
        } else {
            0.0
        },
        stall_max_ms: 0.0,
        reason,
    });
}

/// Quiesce the write path of a fixture WITHOUT a concurrent writer: the
/// direct inserts only bump the in-memory counter, so persist it, then
/// await journal-writer termination via BOTH public seams the reopen phase
/// already uses — `RepoInstance::shutdown_clean` (remaining budget of the
/// ONE absolute deadline: flush + clean-horizon checkpoint) and
/// `RepoInstance::seed_stop_journal_writer` (`shutdown_and_wait` on the
/// changefeed journal writer). THEN, still under the SAME one-phase
/// deadline, the overlay is truly drained: the repo gate's ACTUAL durable
/// watermark is obtained via the public `RepoInstance::tx_gate()` /
/// `RepoTxGate::durable_watermark()` (NOT
/// `MvccStore::current_committed_version()`, which is the gate's
/// `last_committed`), and `MvccStore::gc_overlay_to(watermark)` is called
/// (a sync call). The overlay length is reported BEFORE and AFTER the GC
/// via the public `TableManager::mvcc_store()` / `overlay_len()` seam on
/// `SCALE_NOTE note=overlay_len ... stage=pre_gc|post_gc` lines; a
/// non-zero post-GC length additionally prints
/// `SCALE_NOTE note=overlay_not_drained ...` and the caller STILL runs the
/// cold scan. The repository stays usable after the flush window (the
/// cold-open close latch is lifted at window end), so the fixture remains
/// valid for the cold scan, the snapshot scans and the DDL phases.
/// Returns `(fractional ms, post-gc overlay_len)` on success.
pub async fn quiesce_repo(
    run: &mut Run,
    phase: &str,
    repo: &RepoInstance,
    n: u64,
) -> Option<(f64, usize)> {
    let deadline = Instant::now() + phase_bound();
    let _ = shamir_bench_utils::peak_mem::reset();
    let started = StdInstant::now();
    let drained = timeout_at(deadline, async {
        let mgr = repo
            .get_table(TABLE)
            .await
            .map_err(|e| format!("get_table {e}"))?;
        mgr.counter()
            .persist()
            .await
            .map_err(|e| format!("counter_persist {e}"))?;
        drop(mgr);
        let budget = deadline.saturating_duration_since(Instant::now());
        repo.shutdown_clean(budget)
            .await
            .map_err(|e| format!("shutdown_clean {e}"))?;
        repo.seed_stop_journal_writer()
            .await
            .map_err(|e| format!("seed_stop_journal_writer {e}"))?;
        // Actual durable watermark from the repo's transaction gate, then
        // the synchronous overlay GC (same deadline scope).
        let watermark = repo
            .tx_gate()
            .await
            .map_err(|e| format!("tx_gate {e}"))?
            .durable_watermark();
        let mgr = repo
            .get_table(TABLE)
            .await
            .map_err(|e| format!("get_table {e}"))?;
        let mvcc = mgr
            .mvcc_store()
            .ok_or_else(|| "mvcc_store_unavailable".to_string())?;
        let pre = mvcc.overlay_len();
        println!("SCALE_NOTE note=overlay_len phase={phase} n={n} overlay_len={pre} stage=pre_gc");
        mvcc.gc_overlay_to(watermark);
        let post = mvcc.overlay_len();
        println!(
            "SCALE_NOTE note=overlay_len phase={phase} n={n} overlay_len={post} \
             stage=post_gc durable_watermark={watermark}"
        );
        if post > 0 {
            println!(
                "SCALE_NOTE note=overlay_not_drained phase={phase} n={n} \
                 overlay_len={post} durable_watermark={watermark}"
            );
        }
        Ok::<usize, String>(post)
    })
    .await;
    let elapsed = started.elapsed();
    let ms = elapsed.as_secs_f64() * 1e3;
    let (status, reason, post_gc) = match drained {
        Ok(Ok(post)) => ("ok", "-", post),
        Ok(Err(e)) => {
            println!("SCALE_ERROR phase={phase} error={e}");
            ("error", "quiesce_failed", 0)
        }
        Err(_) => ("timeout", "quiesce_timeout", 0),
    };
    run.record(PhaseRecord {
        phase,
        family: "-",
        status,
        rows: 0,
        writer_rows: 0,
        writer_total_rows: 0,
        elapsed: Duration::from_secs_f64(ms / 1e3),
        rows_per_sec: 0.0,
        stall_max_ms: 0.0,
        reason,
    });
    if status == "ok" {
        Some((ms, post_gc))
    } else {
        None
    }
}
