//! Shared configuration, phase-record model and machine-readable reporting
//! for the SCALE-ENVELOPE-1M bench. The crate-level rationale (why this is
//! not `bench_scale_tool::Harness`) lives in `main.rs`.

use std::time::Duration;

/// Table under measurement in every fixture.
pub const TABLE: &str = "scale_envelope";
pub const DEFAULT_ROWS: u64 = 1_000_000;
pub const DEFAULT_PHASE_SECS: u64 = 1800;
/// Writer pacing (env `SHAMIR_SCALE_ENVELOPE_WRITE_INTERVAL_MS`): sleep
/// between writer single-row inserts so a regular index phase cannot pile up
/// millions of writes / a multi-GB allocator peak. Default 8 ms.
pub const DEFAULT_WRITE_INTERVAL_MS: u64 = 8;
/// Successful writer rows allowed per DDL phase (env
/// `SHAMIR_SCALE_ENVELOPE_WRITER_MAX_ROWS`); after the cap the writer stops
/// issuing writes while the DDL continues. Default 2000.
pub const DEFAULT_WRITER_MAX_ROWS: u64 = 2_000;
/// Vector family: dim 64 is a compact but REALISTIC embedding width; the
/// 4M-row bound is a MEMORY envelope (~256 MiB of f32 payload plus the
/// HNSW graph at 1M rows). Above it the family is skipped with a printed
/// machine-readable reason, using the CURRENT table cardinality (sampled
/// after writer readiness).
pub const VECTOR_MAX_ROWS: u64 = 4_000_000;
pub const VECTOR_DIM: u32 = 64;

/// Scaling mode row counts (env `SHAMIR_SCALE_ENVELOPE_SCALING_ROWS`),
/// comma-separated strict u64 list, default below.
pub const DEFAULT_SCALING_ROWS: &[u64] = &[50_000, 100_000, 200_000, 400_000];

/// Strict parse of `SHAMIR_SCALE_ENVELOPE_SCALING_ROWS`: comma-separated
/// positive u64 tokens; empty, malformed, zero or empty-token lists are
/// errors (caller prints SCALE_ERROR and exits before any phase). Absence
/// defaults to `DEFAULT_SCALING_ROWS`.
pub fn parse_scaling_rows() -> Result<Vec<u64>, String> {
    let raw = match std::env::var("SHAMIR_SCALE_ENVELOPE_SCALING_ROWS") {
        Ok(v) => v,
        Err(std::env::VarError::NotPresent) => return Ok(DEFAULT_SCALING_ROWS.to_vec()),
        Err(_) => return Err("reason=non_unicode".to_string()),
    };
    if raw.is_empty() {
        return Err("reason=empty".to_string());
    }
    let mut out = Vec::new();
    for tok in raw.split(',') {
        if tok.trim().is_empty() {
            return Err(format!("reason=empty_token raw={raw}"));
        }
        let v: u64 = tok
            .trim()
            .parse()
            .map_err(|_| format!("reason=malformed raw={raw} token={tok}"))?;
        if v == 0 {
            return Err(format!("reason=zero raw={raw} token={tok}"));
        }
        out.push(v);
    }
    Ok(out)
}

pub fn env_u64(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

pub fn phase_bound() -> Duration {
    Duration::from_secs(env_u64(
        "SHAMIR_SCALE_ENVELOPE_PHASE_SECS",
        DEFAULT_PHASE_SECS,
    ))
}

/// Opt-in scaling-mode MVCC overlay GC (env
/// `SHAMIR_SCALE_ENVELOPE_SCALING_GC`): ONLY the exact value `1` enables it
/// (default OFF — the cold state comes from close+reopen instead).
pub fn scaling_gc_enabled() -> bool {
    std::env::var("SHAMIR_SCALE_ENVELOPE_SCALING_GC").as_deref() == Ok("1")
}

/// Scaling-mode GC row-count cutoff (env
/// `SHAMIR_SCALE_ENVELOPE_SCALING_GC_MAX_ROWS`): the opt-in GC fixture is
/// loaded and measured only at or below this many rows; above it the GC
/// phases are skipped with `reason=gc_above_max_rows`.
pub const DEFAULT_SCALING_GC_MAX_ROWS: u64 = 100_000;

pub fn scaling_gc_max_rows() -> u64 {
    env_u64(
        "SHAMIR_SCALE_ENVELOPE_SCALING_GC_MAX_ROWS",
        DEFAULT_SCALING_GC_MAX_ROWS,
    )
}

/// Linux process high-water RSS in KiB from `/proc/self/status` (`VmHWM`).
/// `None` (printed as `unavailable`) on non-Linux or unreadable status.
pub fn peak_rss_kib() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("VmHWM:") {
            let kib = rest.trim().strip_suffix(" kB")?.trim().parse().ok()?;
            return Some(kib);
        }
    }
    None
}

/// Fields of one machine-readable phase record. `writer_rows` is the number
/// of successful writes whose COMPLETION fell inside the DDL window (the
/// stall population); `writer_total_rows` is ALL successful writes of the
/// phase (warm-up, in-window, and any pre-cap writes of skipped phases).
pub struct PhaseRecord<'a> {
    pub phase: &'a str,
    pub family: &'a str,
    pub status: &'a str,
    pub rows: u64,
    pub writer_rows: u64,
    pub writer_total_rows: u64,
    pub elapsed: Duration,
    pub rows_per_sec: f64,
    pub stall_max_ms: f64,
    pub reason: &'a str,
}

/// Run-wide tracker. `record` CENTRALIZES failure marking: any status
/// except `ok`/intentional `skipped` fails the run (exit is nonzero). Note
/// `no_stall_sample` marks the run failed here — it IS a failed measurement —
/// while the build-level fixture-safety outcome is decided separately by
/// `build::BuildOutcome`.
pub struct Run {
    peak_max: usize,
    failed: bool,
}

impl Run {
    pub fn new() -> Self {
        Self {
            peak_max: 0,
            failed: false,
        }
    }
    pub fn record(&mut self, rec: PhaseRecord) {
        if rec.status != "ok" && rec.status != "skipped" {
            self.failed = true;
        }
        self.peak_max = self.peak_max.max(phase_line(rec));
    }
    pub fn failed(&self) -> bool {
        self.failed
    }
    pub fn peak_max(&self) -> usize {
        self.peak_max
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
         writer_rows={wr} writer_total_rows={wtr} elapsed_ms={:.0} \
         rows_per_sec={rps:.1} stall_max_ms={sm:.1} peak_bytes={peak} \
         peak_rss_kib={rss} reason={reason}",
        rec.elapsed.as_secs_f64() * 1e3,
        p = rec.phase,
        fam = rec.family,
        s = rec.status,
        rws = rec.rows,
        wr = rec.writer_rows,
        wtr = rec.writer_total_rows,
        rps = rec.rows_per_sec,
        sm = rec.stall_max_ms,
        reason = rec.reason,
    );
    peak
}

/// Emit a dependent phase as skipped (machine-readable reason). `rows` is
/// the real starting cardinality when sampled (vector cutoff), else 0;
/// skips never fail the run — the failed root keeps the exit nonzero.
pub fn skipped_line(run: &mut Run, phase: &str, family: &str, reason: &str, rows: u64) {
    run.record(PhaseRecord {
        phase,
        family,
        status: "skipped",
        rows,
        writer_rows: 0,
        writer_total_rows: 0,
        elapsed: Duration::ZERO,
        rows_per_sec: 0.0,
        stall_max_ms: 0.0,
        reason,
    });
}

/// Zero-row error/timeout record: all fields, both memory metrics, centralized.
pub fn rec_zero(run: &mut Run, phase: &str, family: &str, status: &str, reason: &str) {
    run.record(PhaseRecord {
        phase,
        family,
        status,
        rows: 0,
        writer_rows: 0,
        writer_total_rows: 0,
        elapsed: Duration::ZERO,
        rows_per_sec: 0.0,
        stall_max_ms: 0.0,
        reason,
    });
}
