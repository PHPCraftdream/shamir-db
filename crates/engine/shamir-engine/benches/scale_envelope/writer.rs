//! Paced, capped concurrent writer and the DDL-window stall tracker for the
//! SCALE-ENVELOPE-1M bench.
//!
//! Pacing: the writer sleeps `interval` between single-row inserts (env
//! `SHAMIR_SCALE_ENVELOPE_WRITE_INTERVAL_MS`, default 8 ms) and stops issuing
//! writes after `max_rows` SUCCESSFUL writes for the phase (env
//! `SHAMIR_SCALE_ENVELOPE_WRITER_MAX_ROWS`, default 2000) — the DDL then
//! continues without further writer load. IDs come from ONE shared monotonic
//! sequence across all writer phases (globally unique per fixture); there is
//! no duplicate/retry loop: the first insert error terminates the writer with
//! `Err`.
//!
//! Stall accounting: for EVERY write ATTEMPT the issue time is captured. On
//! SUCCESSFUL completion the latency is a stall sample iff the attempt
//! interval [issued, completed] INTERSECTS the recorded DDL window —
//! including attempts completing after the DDL ended and attempts issued
//! before it began. Successful completions INSIDE the window are counted
//! separately (`window_ok`): the phase needs at least one for `status=ok`.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant as StdInstant};

use shamir_engine::table::TableManager;
use tokio::sync::oneshot;

use super::fixture::{key_ids, row};
use super::model::{env_u64, DEFAULT_WRITER_MAX_ROWS, DEFAULT_WRITE_INTERVAL_MS};

/// Writer pacing configuration (parsed from env once, shared by phases).
#[derive(Clone)]
pub struct WriterPace {
    pub interval_ms: u64,
    pub interval: Duration,
    pub max_rows: u64,
}

pub fn pace_from_env() -> WriterPace {
    let interval_ms = env_u64(
        "SHAMIR_SCALE_ENVELOPE_WRITE_INTERVAL_MS",
        DEFAULT_WRITE_INTERVAL_MS,
    )
    .max(1);
    WriterPace {
        interval_ms,
        interval: Duration::from_millis(interval_ms),
        max_rows: env_u64(
            "SHAMIR_SCALE_ENVELOPE_WRITER_MAX_ROWS",
            DEFAULT_WRITER_MAX_ROWS,
        ),
    }
}

/// Writer accounting for one DDL phase.
///
/// `total_ok` = ALL successful commits (reported as `writer_total_rows`).
/// `window_ok` = successful commits whose COMPLETION fell inside the DDL
/// window (reported as `writer_rows`). `overlap_ok`/`overlap_stall_ns`
/// update on every successful write whose attempt interval intersects the
/// DDL window — completions after the window closed still count when the
/// attempt was issued before the window ended.
pub struct OverlapTracker {
    total_ok: AtomicU64,
    window_ok: AtomicU64,
    overlap_ok: AtomicU64,
    overlap_stall_ns: AtomicU64,
    /// `(window_start, window_end)`; `end` is `None` while the DDL is
    /// still in flight (unbounded end = any attempt may still overlap).
    window: Mutex<Option<(Option<StdInstant>, Option<StdInstant>)>>,
}

impl OverlapTracker {
    pub fn new() -> Self {
        Self {
            total_ok: AtomicU64::new(0),
            window_ok: AtomicU64::new(0),
            overlap_ok: AtomicU64::new(0),
            overlap_stall_ns: AtomicU64::new(0),
            window: Mutex::new(None),
        }
    }

    /// Open the DDL window immediately before the DDL future is first polled.
    pub fn open_window(&self, start: StdInstant) {
        *self.window.lock().unwrap() = Some((Some(start), None));
    }

    /// Close the DDL window after the DDL resolved or timed out.
    pub fn close_window(&self, end: StdInstant) {
        if let Some(w) = &mut *self.window.lock().unwrap() {
            w.1 = Some(end);
        }
    }

    fn on_success(&self, issued: StdInstant, latency: Duration) {
        let completed = StdInstant::now();
        self.total_ok.fetch_add(1, Ordering::Relaxed);
        let guard = self.window.lock().unwrap();
        if let Some((start, end)) = *guard {
            let completed_after_start = start.is_none_or(|s| completed >= s);
            // While the window is open the end is unbounded: any completed
            // attempt overlaps (it was issued before "now", the DDL is still
            // running). After close, the attempt must have been issued
            // before the window ended.
            let issued_before_end = end.is_none_or(|e| issued <= e);
            if completed_after_start && issued_before_end {
                self.overlap_ok.fetch_add(1, Ordering::Relaxed);
                self.overlap_stall_ns
                    .fetch_max(latency.as_nanos() as u64, Ordering::Relaxed);
                if end.is_some_and(|e| completed <= e) {
                    self.window_ok.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
    }

    pub fn total(&self) -> u64 {
        self.total_ok.load(Ordering::Relaxed)
    }
    pub fn window_completions(&self) -> u64 {
        self.window_ok.load(Ordering::Relaxed)
    }
    pub fn overlap(&self) -> u64 {
        self.overlap_ok.load(Ordering::Relaxed)
    }
    pub fn stall_ms(&self) -> f64 {
        self.overlap_stall_ns.load(Ordering::Relaxed) as f64 / 1e6
    }
}

/// Concurrent writer: paced, capped single-row inserts until `stop`, the cap,
/// or the first insert error; signals `ready` after the first success.
/// Returns `Err` on the first insert error (storage may be mutated — the
/// caller must discard the fixture).
pub async fn run_writer(
    mgr: TableManager,
    stop: Arc<AtomicBool>,
    tracker: Arc<OverlapTracker>,
    id_seq: Arc<AtomicU64>,
    pace: WriterPace,
    ready: Option<oneshot::Sender<()>>,
) -> Result<(), String> {
    let [id_key, city_key, title_key, qty_key, vec_key] = key_ids(&mgr).await;
    let mut ready = ready;
    while !stop.load(Ordering::Relaxed) {
        // Cap reached: stop issuing writes; the DDL continues undisturbed.
        if tracker.total() >= pace.max_rows {
            break;
        }
        let base = id_seq.fetch_add(1, Ordering::Relaxed);
        let issued = StdInstant::now();
        match mgr
            .insert(&row(base, id_key, city_key, title_key, qty_key, vec_key))
            .await
        {
            Ok(_) => {
                tracker.on_success(issued, issued.elapsed());
                if let Some(tx) = ready.take() {
                    let _ = tx.send(());
                }
            }
            Err(e) => return Err(format!("writer insert failed at id={base}: {e}")),
        }
        tokio::time::sleep(pace.interval).await;
    }
    Ok(())
}
