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

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant as StdInstant};

use shamir_engine::query::filter::eval_context::FilterContext;
use shamir_engine::repo::{BoxRepoFactory, RepoInstance};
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
) -> bool {
    let setup = timeout_at(deadline, async {
        let mgr = fixture.repo.get_table(TABLE).await.ok()?;
        let keys = key_ids(&mgr).await;
        Some((mgr, keys))
    })
    .await;
    let (mgr, keys) = match setup {
        Ok(Some(pair)) => pair,
        Ok(None) => {
            record_load(
                run,
                phase,
                rows,
                "error",
                "table_setup_failed",
                started.elapsed(),
                0,
            );
            return false;
        }
        Err(_) => {
            record_load(
                run,
                phase,
                rows,
                "timeout",
                "table_setup_timeout",
                started.elapsed(),
                0,
            );
            return false;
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
    record_load(run, phase, rows, status, reason, started.elapsed(), loaded);
    status == "ok"
}

/// Load N rows into a fresh fixture under ONE absolute deadline covering
/// open, setup and the insertion loop. Returns None on timeout/error
/// (fixture dirty; never reused). `status=ok` always carries `reason=-`;
/// incomplete/error loads are failed phases.
pub async fn load_fixture(run: &mut Run, phase: &str, rows: u64) -> Option<Fixture> {
    let deadline = Instant::now() + phase_bound();
    let _ = shamir_bench_utils::peak_mem::reset();
    let started = StdInstant::now();
    let fixture = match create_fixture(phase, deadline).await {
        Ok(f) => f,
        Err((status, reason)) => {
            record_load(run, phase, rows, status, reason, started.elapsed(), 0);
            return None;
        }
    };
    if load_rows(run, phase, &fixture, deadline, started, rows).await {
        Some(fixture)
    } else {
        None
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
    load_rows(run, phase, fixture, deadline, started, rows).await
}
