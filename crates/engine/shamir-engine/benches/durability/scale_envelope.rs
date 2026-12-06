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
//!                           stall seen by a concurrent writer. Stall and the
//!                           overlap sample counter are accounted ONLY while
//!                           the DDL is in flight (an atom set immediately
//!                           before the DDL future is polled, cleared
//!                           immediately after it resolves/times out) and
//!                           only on SUCCESSFUL writes. `rows` is the ACTUAL
//!                           cardinality sampled at DDL start (never the
//!                           stale load N); the vector cutoff uses it.
//!   load:<cfg>            — a FRESH independently loaded fixture per
//!                           reopen configuration below.
//!   create_index:<cfg>    — the config's index build(s); as above.
//!   reopen:<cfg>          — current cardinality sample, journal-writer
//!                           shutdown via the PUBLIC
//!                           `RepoInstance::shutdown_clean`, drop, reopen,
//!                           then a REAL table read (builder query through
//!                           `TableManager::read`, must return a record when
//!                           count > 0) AND a count (`counter().get()`),
//!                           plus verification that every expected index is
//!                           present and `Ready` in the index2 registry (a
//!                           `Failed`/degraded restore is a FAILURE). `rows`
//!                           is the cardinality at reopen start, not load N.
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
//! payload plus the HNSW graph; SKIPPED above the 4M-row memory envelope
//! (`vector_only` also skips its reopen; `fts_functional_vector` still
//! measures and verifies the other two families on reopen).
//! Each phase is bounded by ONE absolute deadline
//! `SHAMIR_SCALE_ENVELOPE_PHASE_SECS` (default 1800) shared across ALL
//! awaits in the phase (setup, measured operation, writer stop/join) via
//! `timeout_at`; at the bound a `status=timeout` line is printed instead of
//! hanging; writer joins are bounded (stuck writer aborted/reaped). A
//! fixture whose load or ANY mutating phase errored/timed out (or produced
//! `no_stall_sample`) is NEVER reused: remaining DDL phases on it become
//! `status=skipped reason=prior_ddl_failed`, dropped, fresh fixtures only.
//!
//! Memory per phase: `peak_bytes` is `shamir_bench_utils::peak_mem` — the
//! allocator LIVE bytes watermark (NOT OS RSS); `peak_rss_kib` is the Linux
//! process high-water RSS from `/proc/self/status` (`VmHWM`), `unavailable`
//! on non-Linux. Both appear on every line and the aggregate.
//!
//! Machine-readable phase line (one per phase, stdout; every line carries
//! ALL fields):
//!   SCALE_PHASE phase=<p> family=<f|-> status=<ok|error|timeout|skipped| \
//!     no_stall_sample> rows=<n> writer_rows=<n> elapsed_ms=<n> \
//!     rows_per_sec=<f> stall_max_ms=<f> peak_bytes=<n> \
//!     peak_rss_kib=<n|unavailable> reason=<r|->
//! A DDL phase is `status=ok` ONLY if a successful single-row write
//! COMPLETED WHILE THE DDL WAS ACTIVE (dedicated overlap counter); otherwise
//! `status=no_stall_sample`. `writer_rows` is the writer's TOTAL successful
//! commit count, tracked separately. Failure marking is centralized in the
//! record printer: any status other than `ok`/intentional `skipped` makes
//! the final exit NONZERO, so no phase error can accidentally exit 0. The
//! process exits NONZERO after printing all results if ANY phase failed,
//! timed out, lacked an overlapping successful writer sample, or failed
//! readiness; every expected phase emits a line even after an early stop.
//! Non-phase diagnostics use the distinct prefixes `SCALE_NOTE` and
//! `SCALE_ERROR`; the `SCALE_PHASE` line stays authoritative.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant as StdInstant};

use shamir_bench_utils::install_peak_alloc;
use shamir_engine::query::filter::eval_context::FilterContext;
use shamir_engine::repo::{BoxRepoFactory, RepoInstance};
use shamir_engine::table::{TableConfig, TableManager};
use shamir_index::kind::IndexKind;
use shamir_index::IndexState;
use shamir_query_builder::query::Query;
use shamir_query_types::admin::types::CreateIndexOp;
use shamir_types::core::interner::{InternerKey, TouchInd};
use shamir_types::types::common::{new_map, new_map_wc};
use shamir_types::types::value::InnerValue;
use tempfile::TempDir;
use tokio::sync::oneshot;
use tokio::time::timeout_at;
// Deadlines use Tokio's `Instant` (required by `timeout_at`); StdInstant = std.
use tokio::time::Instant;

install_peak_alloc!();

const TABLE: &str = "scale_envelope";
const DEFAULT_ROWS: u64 = 1_000_000;
const DEFAULT_PHASE_SECS: u64 = 1800;
const REOPEN_RETRIES: usize = 10;
/// Reap bound for an aborted writer task; never hang on join.
const WRITER_REAP_SECS: u64 = 5;
/// Vector family: dim 64 is a compact but REALISTIC embedding width; the
/// 4M-row bound is a MEMORY envelope (~256 MiB of f32 payload plus the
/// HNSW graph at 1M rows). Above it the family is skipped with a printed
/// machine-readable reason, using the CURRENT table cardinality.
const VECTOR_MAX_ROWS: u64 = 4_000_000;
const VECTOR_DIM: u32 = 64;

fn env_u64(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

fn phase_bound() -> Duration {
    Duration::from_secs(env_u64(
        "SHAMIR_SCALE_ENVELOPE_PHASE_SECS",
        DEFAULT_PHASE_SECS,
    ))
}

/// Linux process high-water RSS in KiB from `/proc/self/status` (`VmHWM`).
/// `None` (printed as `unavailable`) on non-Linux or unreadable status.
fn peak_rss_kib() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("VmHWM:") {
            let kib = rest.trim().strip_suffix(" kB")?.trim().parse().ok()?;
            return Some(kib);
        }
    }
    None
}

/// Fields of one machine-readable phase record.
struct PhaseRecord<'a> {
    phase: &'a str,
    family: &'a str,
    status: &'a str,
    rows: u64,
    writer_rows: u64,
    elapsed: Duration,
    rows_per_sec: f64,
    stall_max_ms: f64,
    reason: &'a str,
}

/// Run-wide tracker. `record` CENTRALIZES failure marking: any status
/// except `ok`/intentional `skipped` fails the run (exit is nonzero).
struct Run {
    peak_max: usize,
    failed: bool,
}

impl Run {
    fn record(&mut self, rec: PhaseRecord) {
        if rec.status != "ok" && rec.status != "skipped" {
            self.failed = true;
        }
        self.peak_max = self.peak_max.max(phase_line(rec));
    }
}

/// Print one phase line; returns its `peak_bytes` for the aggregate max.
fn phase_line(rec: PhaseRecord) -> usize {
    let peak = shamir_bench_utils::peak_mem::current_peak();
    let rss = match peak_rss_kib() {
        Some(kib) => kib.to_string(),
        None => "unavailable".to_string(),
    };
    println!(
        "SCALE_PHASE phase={p} family={fam} status={s} rows={rws} \
         writer_rows={wr} elapsed_ms={:.0} rows_per_sec={rps:.1} \
         stall_max_ms={sm:.1} peak_bytes={peak} peak_rss_kib={rss} \
         reason={reason}",
        rec.elapsed.as_secs_f64() * 1e3,
        p = rec.phase,
        fam = rec.family,
        s = rec.status,
        rws = rec.rows,
        wr = rec.writer_rows,
        rps = rec.rows_per_sec,
        sm = rec.stall_max_ms,
        reason = rec.reason,
    );
    peak
}

/// Emit a dependent phase as skipped (machine-readable reason). `rows` is
/// the real starting cardinality when sampled (vector cutoff), else 0;
/// skips never fail the run — the failed root keeps the exit nonzero.
fn skipped_line(run: &mut Run, phase: &str, family: &str, reason: &str, rows: u64) {
    run.record(PhaseRecord {
        phase,
        family,
        status: "skipped",
        rows,
        writer_rows: 0,
        elapsed: Duration::ZERO,
        rows_per_sec: 0.0,
        stall_max_ms: 0.0,
        reason,
    });
}

/// Zero-row error/timeout record: all fields, both memory metrics, centralized.
fn rec_zero(run: &mut Run, phase: &str, family: &str, status: &str, reason: &str) {
    run.record(PhaseRecord {
        phase,
        family,
        status,
        rows: 0,
        writer_rows: 0,
        elapsed: Duration::ZERO,
        rows_per_sec: 0.0,
        stall_max_ms: 0.0,
        reason,
    });
}

/// Row i: several scalar fields, a text field for FTS, a functional-index
/// field (`city`, `lower`) and a dim-64 f32 embedding list for the vector
/// family.
fn row(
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

async fn key_ids(mgr: &TableManager) -> [u64; 5] {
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

struct Fixture {
    _dir: TempDir,
    repo: RepoInstance,
}

async fn open(path: std::path::PathBuf) -> Result<RepoInstance, String> {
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
async fn current_rows(mgr: &TableManager) -> Result<u64, String> {
    mgr.counter()
        .get()
        .await
        .map_err(|e| format!("counter read failed: {e}"))
}

/// Writer accounting for one DDL phase. `total_ok` = TOTAL successful
/// commits; `overlap_ok`/`overlap_stall_ns` update ONLY while `ddl_active`
/// is true, on SUCCESSFUL writes (startup/drain/failed writes excluded).
struct OverlapTracker {
    total_ok: AtomicU64,
    overlap_ok: AtomicU64,
    overlap_stall_ns: AtomicU64,
    ddl_active: AtomicBool,
}

impl OverlapTracker {
    fn new() -> Self {
        Self {
            total_ok: AtomicU64::new(0),
            overlap_ok: AtomicU64::new(0),
            overlap_stall_ns: AtomicU64::new(0),
            ddl_active: AtomicBool::new(false),
        }
    }
    fn on_success(&self, latency: Duration) {
        self.total_ok.fetch_add(1, Ordering::Relaxed);
        if self.ddl_active.load(Ordering::Relaxed) {
            self.overlap_ok.fetch_add(1, Ordering::Relaxed);
            self.overlap_stall_ns
                .fetch_max(latency.as_nanos() as u64, Ordering::Relaxed);
        }
    }
    fn total(&self) -> u64 {
        self.total_ok.load(Ordering::Relaxed)
    }
    fn overlap(&self) -> u64 {
        self.overlap_ok.load(Ordering::Relaxed)
    }
    fn stall_ms(&self) -> f64 {
        self.overlap_stall_ns.load(Ordering::Relaxed) as f64 / 1e6
    }
}

/// Concurrent writer: single-row inserts until `stop`, signalling `ready` after the first success.
async fn run_writer(
    mgr: TableManager,
    stop: Arc<AtomicBool>,
    tracker: Arc<OverlapTracker>,
    id_seq: Arc<AtomicU64>,
    ready: Option<oneshot::Sender<()>>,
) {
    let [id_key, city_key, title_key, qty_key, vec_key] = key_ids(&mgr).await;
    let mut ready = ready;
    while !stop.load(Ordering::Relaxed) {
        let base = id_seq.fetch_add(1, Ordering::Relaxed);
        let start = StdInstant::now();
        let res = mgr
            .insert(&row(base, id_key, city_key, title_key, qty_key, vec_key))
            .await;
        if res.is_ok() {
            tracker.on_success(start.elapsed());
            if let Some(tx) = ready.take() {
                let _ = tx.send(());
            }
        }
    }
}

fn create_op(name: &str, fields: &[&str]) -> CreateIndexOp {
    CreateIndexOp {
        create_index: name.into(),
        table: TABLE.into(),
        fields: fields.iter().map(|f| vec![f.to_string()]).collect(),
        unique: false,
        sorted: false,
        repo: "scale_envelope".into(),
        index_type: None,
        fts_tokenizer: None,
        fts_language: None,
        functional_op: None,
        functional_args: None,
        vector_dim: None,
        vector_metric: None,
        vector_quantization: None,
        include: Vec::new(),
        if_not_exists: false,
    }
}

fn op_with(mut op: CreateIndexOp, edit: impl FnOnce(&mut CreateIndexOp)) -> CreateIndexOp {
    edit(&mut op);
    op
}

/// How one family is built. Production `create_index_v2` only dispatches the
/// `btree` type to `create_index`/`create_unique_index` and never inspects
/// `op.sorted`, so the base families call the dedicated public methods
/// directly; only index2 (fts/functional/vector) goes through `create_index_v2`.
enum BuildKind {
    Regular(&'static str, &'static [&'static str]),
    Unique(&'static str, &'static [&'static str]),
    Sorted(&'static str, &'static [&'static str]),
    Index2(Box<CreateIndexOp>),
}

/// The concrete DDL for a family token (fts/functional/vector configs).
fn build_for(family: &str) -> BuildKind {
    match family {
        "regular" => BuildKind::Regular("by_city", &["city"]),
        "unique" => BuildKind::Unique("by_id", &["id"]),
        "sorted" => BuildKind::Sorted("by_qty_sorted", &["qty"]),
        "fts" => BuildKind::Index2(Box::new(op_with(create_op("title_fts", &["title"]), |o| {
            o.index_type = Some("fts".into());
        }))),
        "functional" => {
            BuildKind::Index2(Box::new(op_with(create_op("city_lower", &["city"]), |o| {
                o.index_type = Some("functional".into());
                o.functional_op = Some("lower".into());
            })))
        }
        "vector" => BuildKind::Index2(Box::new(op_with(create_op("vec_ann", &["vec"]), |o| {
            o.index_type = Some("vector".into());
            o.vector_dim = Some(VECTOR_DIM);
            o.vector_metric = Some("cosine".into());
        }))),
        _ => unreachable!("unknown family token"),
    }
}

/// Expected post-reopen registry entry per family token: name/kind must
/// match AND the state must be `Ready` (a `Failed`/`Building` restore fails).
fn expect_ready(desc: &shamir_index::model::descriptor::IndexDescriptor, family: &str) -> bool {
    let kind_ok = match family {
        "fts" => matches!(desc.kind, IndexKind::Fts { .. }) && desc.name == "title_fts",
        "functional" => matches!(desc.kind, IndexKind::Functional(_)) && desc.name == "city_lower",
        "vector" => matches!(desc.kind, IndexKind::Vector(_)) && desc.name == "vec_ann",
        _ => false,
    };
    kind_ok && desc.state == IndexState::Ready
}

/// REAL table read via public `TableManager::read` (builder query, one
/// record); returns records read, propagating errors.
async fn readiness_read(mgr: &TableManager) -> Result<usize, String> {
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

/// Build one index family. ONE absolute deadline at entry covers EVERY
/// await: `get_table`, cardinality fetch, writer-ready wait, the DDL, and
/// writer stop/join. The DDL is timed in isolation; `ddl_active` opens
/// immediately before the DDL future is polled, closes after it resolves/
/// times out. Vector cutoff uses the CURRENT cardinality under the deadline.
/// Returns "ok" only when the DDL succeeded AND at least one successful
/// single-row write completed while it was active; "skipped" = intentional
/// vector cutoff; "failed" otherwise (centrally fails the run).
async fn build_family(
    run: &mut Run,
    repo: &RepoInstance,
    phase: &str,
    family: &str,
    build: Option<BuildKind>,
    id_seq: Arc<AtomicU64>,
) -> &'static str {
    let deadline = Instant::now() + phase_bound();
    let _ = shamir_bench_utils::peak_mem::reset();
    let mgr = match timeout_at(deadline, repo.get_table(TABLE)).await {
        Ok(Ok(m)) => m,
        Ok(Err(e)) => {
            println!("SCALE_ERROR phase={phase} family={family} error=get_table {e}");
            rec_zero(run, phase, family, "error", "get_table_failed");
            return "failed";
        }
        Err(_) => {
            rec_zero(run, phase, family, "timeout", "get_table_timeout");
            return "failed";
        }
    };
    let rows = match timeout_at(deadline, current_rows(&mgr)).await {
        Ok(Ok(n)) => n,
        Ok(Err(e)) => {
            println!("SCALE_ERROR phase={phase} family={family} error={e}");
            rec_zero(run, phase, family, "error", "cardinality_read_failed");
            return "failed";
        }
        Err(_) => {
            rec_zero(run, phase, family, "timeout", "cardinality_read_timeout");
            return "failed";
        }
    };
    // Vector family cutoff, decided from the CURRENT cardinality (writers
    // add rows throughout earlier DDL phases) before any writer starts.
    // An intentional skip does not fail the run.
    let build = match build {
        Some(b) if !(family == "vector" && rows > VECTOR_MAX_ROWS) => b,
        _ => {
            println!(
                "SCALE_NOTE phase={phase} family={family} dim={VECTOR_DIM} \
                 cutoff_rows={VECTOR_MAX_ROWS} current_rows={rows}"
            );
            skipped_line(run, phase, family, "rows_above_vector_envelope", rows);
            return "skipped";
        }
    };
    let tracker = Arc::new(OverlapTracker::new());
    let stop = Arc::new(AtomicBool::new(false));
    let (ready_tx, ready_rx) = oneshot::channel();
    let mut writer = tokio::spawn(run_writer(
        mgr.clone(),
        Arc::clone(&stop),
        Arc::clone(&tracker),
        Arc::clone(&id_seq),
        Some(ready_tx),
    ));
    // Writer-ready wait under the SAME absolute deadline.
    let writer_active = timeout_at(deadline, ready_rx).await.is_ok();
    tracker.ddl_active.store(true, Ordering::Relaxed);
    let ddl_started = StdInstant::now();
    let outcome = timeout_at(deadline, async {
        match &build {
            BuildKind::Regular(name, fields) => mgr.create_index(name, fields).await,
            BuildKind::Unique(name, fields) => mgr.create_unique_index(name, fields).await,
            BuildKind::Sorted(name, fields) => mgr.create_sorted_index(name, fields).await,
            BuildKind::Index2(op) => mgr.create_index_v2(op).await,
        }
    })
    .await;
    tracker.ddl_active.store(false, Ordering::Relaxed);
    let ddl_elapsed = ddl_started.elapsed();
    // Writer stop + join, bounded by the SAME phase deadline.
    stop.store(true, Ordering::Relaxed);
    let mut writer_join_timed_out = false;
    match timeout_at(deadline, &mut writer).await {
        Ok(_) => {}
        Err(_) => {
            writer_join_timed_out = true;
            println!(
                "SCALE_NOTE phase={phase} family={family} note=writer_join_timed_out \
                 writer aborted and reaped"
            );
            writer.abort();
            let _ = timeout_at(
                Instant::now() + Duration::from_secs(WRITER_REAP_SECS),
                writer,
            )
            .await;
        }
    }
    let overlap_ok = tracker.overlap();
    let mut status = match outcome {
        Ok(Ok(())) => "ok",
        Ok(Err(e)) => {
            println!("SCALE_ERROR phase={phase} family={family} error={e}");
            "error"
        }
        Err(_) => "timeout",
    };
    if writer_join_timed_out && status == "ok" {
        // The writer join consumed the SAME phase deadline: a phase timeout
        // anywhere forces `status=timeout` even when the DDL itself
        // succeeded with an overlap sample (nonzero exit via `record`).
        status = "timeout";
    }
    if status == "ok" && (!writer_active || overlap_ok == 0) {
        // A measurement needs a SUCCESSFUL single-row write completed while
        // the DDL was active; without one this is not a stall measurement.
        status = "no_stall_sample";
        println!(
            "SCALE_NOTE phase={phase} family={family} \
             note=no_overlapping_successful_write writer_active={writer_active} \
             overlap_ok={overlap_ok}"
        );
    }
    if !writer_active && status != "no_stall_sample" {
        println!(
            "SCALE_NOTE phase={phase} family={family} note=writer_never_signalled \
             reason=no successful first write under the phase deadline"
        );
    }
    run.record(PhaseRecord {
        phase,
        family,
        status,
        rows,
        writer_rows: tracker.total(),
        elapsed: ddl_elapsed,
        rows_per_sec: 0.0,
        stall_max_ms: tracker.stall_ms(),
        reason: "-",
    });
    if status == "ok" {
        "ok"
    } else {
        "failed"
    }
}

/// Load N rows into a fresh fixture under ONE absolute deadline covering
/// open, setup and the insertion loop (timeout result inspected). Returns
/// None on timeout/error (fixture dirty; never reused).
async fn load_fixture(run: &mut Run, phase: &str, rows: u64) -> Option<Fixture> {
    let deadline = Instant::now() + phase_bound();
    let _ = shamir_bench_utils::peak_mem::reset();
    let started = StdInstant::now();
    let fail = |run: &mut Run, status: &str, reason: &str, elapsed: Duration, loaded: u64| {
        if status != "ok" {
            println!(
                "SCALE_ERROR phase={phase} status={status} inserted={loaded} \
                 target_rows={rows} reason={reason}"
            );
        }
        run.record(PhaseRecord {
            phase,
            family: "-",
            status,
            rows: loaded,
            writer_rows: 0,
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
    fail(run, status, "load_incomplete", started.elapsed(), loaded);
    if status == "ok" {
        Some(fixture)
    } else {
        None
    }
}

/// One reopen configuration: a FRESH independently loaded fixture, the
/// configuration's DDL build(s) (fixture discarded after any failed one),
/// then a reopen phase whose ONE absolute deadline covers the pre-shutdown
/// cardinality sample, the journal-writer shutdown (PUBLIC
/// `RepoInstance::shutdown_clean` — no separate journal-writer seam), the
/// drop/reopen, the real table read, the count, and registry verification.
async fn reopen_config(run: &mut Run, cfg: &str, families: &[&str], rows: u64) {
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
        match build_family(
            run,
            &fixture.repo,
            "create_index",
            &format!("{cfg}:{f}"),
            Some(build_for(f)),
            Arc::clone(&id_seq),
        )
        .await
        {
            "ok" => expected.push(f),
            "skipped" => vector_skipped = true,
            _ => fixture_usable = false,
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
        // non-vector families).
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
    // Reopen phase: deadline established here, covering EVERY await below.
    let deadline = Instant::now() + phase_bound();
    let _ = shamir_bench_utils::peak_mem::reset();
    let started = StdInstant::now();
    let Fixture { _dir, repo } = fixture;
    let path = _dir.path().to_path_buf();
    let reopened = timeout_at(deadline, async {
        // Current cardinality at reopen start (writers added rows during
        // the DDL phases); a fetch failure FAILS the phase, no default.
        let mgr0 = repo.get_table(TABLE).await.map_err(|e| {
            println!("SCALE_ERROR phase=reopen:{cfg} error=get_table {e}");
            "get_table_failed"
        })?;
        let count = current_rows(&mgr0).await.map_err(|e| {
            println!("SCALE_ERROR phase=reopen:{cfg} error={e}");
            "cardinality_read_failed"
        })?;
        drop(mgr0);
        // Await the journal-writer shutdown via the PUBLIC seam
        // (`shutdown_clean`), budgeted by the same absolute deadline.
        let budget = deadline.saturating_duration_since(Instant::now());
        if let Err(e) = repo.shutdown_clean(budget).await {
            println!("SCALE_ERROR phase=reopen:{cfg} error=shutdown_clean {e}");
            return Err("shutdown_clean_failed");
        }
        drop(repo);
        let repo = open(path).await.map_err(|e| {
            println!("SCALE_ERROR phase=reopen:{cfg} error={e}");
            "reopen_failed"
        })?;
        // Readiness proof: a REAL table read AND a count.
        let mgr = repo.get_table(TABLE).await.map_err(|e| {
            println!("SCALE_ERROR phase=reopen:{cfg} error=get_table {e}");
            "get_table_failed"
        })?;
        let read_count = readiness_read(&mgr).await.map_err(|e| {
            println!("SCALE_ERROR phase=reopen:{cfg} error={e}");
            "read_failed"
        })?;
        let count_after = current_rows(&mgr).await.map_err(|e| {
            println!("SCALE_ERROR phase=reopen:{cfg} error={e}");
            "count_read_failed"
        })?;
        if count_after > 0 && read_count == 0 {
            println!(
                "SCALE_ERROR phase=reopen:{cfg} error=empty_read_on_nonempty_table \
                     count={count_after}"
            );
            return Err("empty_read");
        }
        // Verify every expected index of THIS configuration is present,
        // `Ready`, not degraded `Failed`, in the index2 registry.
        let descs = mgr.index2_registry().all_descriptors().await;
        for f in &expected {
            if !descs.iter().any(|d| expect_ready(d, f)) {
                let name_present = descs.iter().any(|d| d.name == index_name(f));
                println!(
                    "SCALE_ERROR phase=reopen:{cfg} error=index_not_ready \
                         family={f} name_present={name_present}"
                );
                return Err("index_not_ready");
            }
        }
        println!(
            "SCALE_NOTE phase=reopen:{cfg} note=ready count={count_after} \
                 read_records={read_count}"
        );
        Ok((repo, count))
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
        phase: &format!("reopen:{cfg}"),
        family: "-",
        status,
        rows: reopen_rows,
        writer_rows: 0,
        elapsed,
        rows_per_sec: 0.0,
        stall_max_ms: 0.0,
        reason,
    });
}

/// Registry index name per family token (for precise error reporting).
fn index_name(family: &str) -> &'static str {
    match family {
        "fts" => "title_fts",
        "functional" => "city_lower",
        "vector" => "vec_ann",
        _ => "-",
    }
}

#[tokio::main]
async fn main() {
    if std::env::var("SHAMIR_SCALE_ENVELOPE").as_deref() != Ok("1") {
        println!("skipping the scale-envelope harness; set SHAMIR_SCALE_ENVELOPE=1 to enable it");
        return;
    }
    let rows = env_u64("SHAMIR_SCALE_ENVELOPE_ROWS", DEFAULT_ROWS);
    let mut run = Run {
        peak_max: 0,
        failed: false,
    };

    // Main fixture: load once, then all six DDL families. After the FIRST
    // failed family the fixture is dirty and never reused: remaining
    // families emit skipped records and the fixture is dropped.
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
                // The vector cutoff is decided INSIDE build_family.
                let outcome = build_family(
                    &mut run,
                    repo,
                    "create_index",
                    f,
                    Some(build_for(f)),
                    Arc::clone(&id_seq),
                )
                .await;
                if outcome == "failed" {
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
    reopen_config(&mut run, "fts_only", &["fts"], rows).await;
    reopen_config(&mut run, "functional_only", &["functional"], rows).await;
    reopen_config(&mut run, "vector_only", &["vector"], rows).await;
    reopen_config(
        &mut run,
        "fts_functional_vector",
        &["fts", "functional", "vector"],
        rows,
    )
    .await;

    // Aggregate: max per-phase allocator watermark; RSS is the process
    // high-water mark Linux tracks across the whole run.
    println!(
        "SCALE_PHASE phase=peak_mem family=- status=ok rows=0 writer_rows=0 \
         elapsed_ms=0 rows_per_sec=0 stall_max_ms=0 peak_bytes={} \
         peak_rss_kib={} reason=-",
        run.peak_max,
        match peak_rss_kib() {
            Some(kib) => kib.to_string(),
            None => "unavailable".to_string(),
        }
    );
    // A successful exit must PROVE every required phase completed: nonzero
    // when any phase failed/timed out/had no stall sample/failed readiness.
    if run.failed {
        std::process::exit(1);
    }
}
