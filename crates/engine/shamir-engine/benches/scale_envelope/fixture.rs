//! Fixture lifecycle for the SCALE-ENVELOPE-1M bench: realistic row shape,
//! fixture open/create, live cardinality, the readiness read, and the
//! bounded load phase.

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

use super::model::{Run, TABLE, VECTOR_DIM};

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

/// Load N rows into a fresh fixture under ONE absolute deadline covering
/// open, setup and the insertion loop (timeout result inspected). Returns
/// None on timeout/error (fixture dirty; never reused). `status=ok` always
/// carries `reason=-`; incomplete/error loads are failed phases.
pub async fn load_fixture(run: &mut Run, phase: &str, rows: u64) -> Option<Fixture> {
    let deadline = Instant::now() + super::model::phase_bound();
    let _ = shamir_bench_utils::peak_mem::reset();
    let started = StdInstant::now();
    let fail = |run: &mut Run, status: &str, reason: &str, elapsed: Duration, loaded: u64| {
        if status != "ok" {
            println!(
                "SCALE_ERROR phase={phase} status={status} inserted={loaded} \
                 target_rows={rows} reason={reason}"
            );
        }
        run.record(super::model::PhaseRecord {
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
    };
    let fixture = match timeout_at(deadline, make_fixture()).await {
        Ok(Ok(f)) => f,
        Ok(Err(e)) => {
            println!("SCALE_ERROR phase={phase} error={e}");
            fail(run, "error", "fixture_open_failed", started.elapsed(), 0);
            return None;
        }
        Err(_) => {
            fail(run, "timeout", "fixture_open_timeout", started.elapsed(), 0);
            return None;
        }
    };
    // Setup (get_table + interner keys) inside the SAME load deadline.
    let setup = timeout_at(deadline, async {
        let mgr = fixture.repo.get_table(TABLE).await.ok()?;
        let keys = key_ids(&mgr).await;
        Some((mgr, keys))
    })
    .await;
    let (mgr, keys) = match setup {
        Ok(Some(pair)) => pair,
        Ok(None) => {
            fail(run, "error", "table_setup_failed", started.elapsed(), 0);
            return None;
        }
        Err(_) => {
            fail(run, "timeout", "table_setup_timeout", started.elapsed(), 0);
            return None;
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
    fail(run, status, reason, started.elapsed(), loaded);
    if status == "ok" {
        Some(fixture)
    } else {
        None
    }
}
