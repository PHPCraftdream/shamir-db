//! Parallel record load. The artifact is read serially — one `DumpReader`
//! pass over the verified input, frames in dump order — and its record items
//! are demultiplexed to a FIXED pool of loader workers over bounded chunk
//! channels (there is no tunables mechanism for the worker count, so the
//! parallelism is fixed constants, see task #2201). Each repository is
//! assigned to exactly one worker at first sight and all of its chunks are
//! sent to that worker in dump order; a worker consumes its queue FIFO, so a
//! repository's records are always loaded by one task, sequentially, in dump
//! order. Each worker runs the exact serial per-repo path
//! ([`super::record::load_record`] plus the tail commit) over per-repo
//! `LoadCaches`, so the transaction, interner and duplicate/order invariants
//! of one repository are unchanged; the parallelism spans repositories, whose
//! engines, write domains and interners are independent. Memory is bounded:
//! a repository may run ahead of its worker by at most [`CHUNKS_IN_FLIGHT`]
//! chunks of at most [`CHUNK_RECORDS`] records / [`CHUNK_BYTES`] each, and
//! any worker failure (or the injected test fault) stops the demultiplexer,
//! joins every worker and fails the whole import — nothing is published, the
//! driver discards the stage.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Instant;

use shamir_db::engine::db_instance::db_instance::DbInstance;
use shamir_db::engine::table::InternerManager;
use shamir_db::ShamirDb;
use shamir_sync::replication_seed::{DumpReader, LogicalValue, PortableItem, RecordItem};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use super::super::error::LogicalImportError;
use super::super::reader::CancelledRead;
use super::record;

/// Records per channel chunk handed to a repository worker.
const CHUNK_RECORDS: usize = 256;

/// Projected byte budget per channel chunk (keys + value sizes).
const CHUNK_BYTES: usize = 4 * 1024 * 1024;

/// Channel chunks a repository may run ahead of its worker (bounded
/// run-ahead).
const CHUNKS_IN_FLIGHT: usize = 2;

/// Fixed upper bound on the number of live loader tasks. The previous design
/// spawned one long-lived Tokio worker per repository, so the task count —
/// and with it the worst-case concurrent engine write load — grew with the
/// artifact's repository count even though each channel was bounded. This
/// cap bounds the actual worker count; repositories are distributed over the
/// pool (a worker may own several repositories, but a repository is never
/// split across workers, which is what keeps its chunk order serial).
const MAX_LOADER_WORKERS: usize = 4;

/// Capacity of each worker's inbound chunk queue: enough slack that every
/// repository the worker owns can keep a full run-ahead in flight without
/// the demultiplexer starving the other workers.
const WORKER_QUEUE_CHUNKS: usize = MAX_LOADER_WORKERS * CHUNKS_IN_FLIGHT;

/// Aggregated counters of one parallel record-load attempt.
pub(super) struct ParallelLoad {
    pub(super) records: u64,
    pub(super) interners: BTreeMap<String, InternerManager>,
    pub(super) tx_commits: u64,
    pub(super) peak_staged_bytes: u64,
}

/// One worker-bound chunk of a single repository's record stream.
struct Chunk {
    repository: String,
    items: Vec<RecordItem>,
}

/// Per-repository outbound chunk accumulator.
struct RepoChannel {
    /// Index into the fixed worker pool; fixed at first sight of the repo.
    worker: usize,
    pending: Vec<RecordItem>,
    pending_bytes: usize,
}

/// Read the artifact serially, demultiplex the record items to the fixed
/// worker pool, and join every worker before returning. The first worker
/// failure (or the injected test fault, or cancellation) fails the load
/// after all workers have been joined, so no worker outlives the attempt
/// and the stage discard can never race a live loader.
pub(super) async fn run(
    home: &ShamirDb,
    db_name: &str,
    artifact: &Path,
    cancel: &CancellationToken,
    cap_bytes: u64,
    fault: Option<String>,
) -> Result<ParallelLoad, LogicalImportError> {
    let started = Instant::now();
    let result = run_inner(home, db_name, artifact, cancel, cap_bytes, fault).await;
    let outcome = match &result {
        Ok(_) => "ok",
        Err(LogicalImportError::Cancelled) => "cancelled",
        Err(_) => "error",
    };
    super::super::driver::phase(
        "record_load",
        started,
        &format!("outcome={outcome} mode=parallel"),
    );
    result
}

async fn run_inner(
    home: &ShamirDb,
    db_name: &str,
    artifact: &Path,
    cancel: &CancellationToken,
    cap_bytes: u64,
    fault: Option<String>,
) -> Result<ParallelLoad, LogicalImportError> {
    if cancel.is_cancelled() {
        return Err(LogicalImportError::Cancelled);
    }
    let db = home
        .get_db(db_name)
        .ok_or_else(|| record::load("database disappeared during load".to_string()))?;
    let file = std::fs::File::open(artifact)?;
    let mut reader = DumpReader::new(CancelledRead::new(file, cancel.clone()))
        .map_err(|e| record::artifact_err(e, cancel))?;
    // The fixed pool: spawned up front, joined before this function returns
    // on every path, so no loader outlives the attempt.
    let mut worker_txs = Vec::new();
    let mut handles: Vec<JoinHandle<Result<BTreeMap<String, RepoLoad>, LogicalImportError>>> =
        Vec::new();
    for _ in 0..MAX_LOADER_WORKERS {
        let (tx, rx) = mpsc::channel::<Chunk>(WORKER_QUEUE_CHUNKS);
        worker_txs.push(tx);
        handles.push(tokio::spawn(loader_worker(
            rx,
            db.clone(),
            cap_bytes,
            cancel.clone(),
            fault.clone(),
        )));
    }
    let mut channels: BTreeMap<String, RepoChannel> = BTreeMap::new();
    let mut failure: Option<LogicalImportError> = None;
    loop {
        let item = match reader
            .next_item()
            .map_err(|e| record::artifact_err(e, cancel))
        {
            Ok(item) => item,
            Err(error) => {
                failure.get_or_insert(error);
                break;
            }
        };
        match item {
            Some(PortableItem::Record(item)) => {
                let repo = item.repository.clone();
                let worker = channels.len() % MAX_LOADER_WORKERS;
                let slot = channels.entry(repo.clone()).or_insert_with(|| RepoChannel {
                    // Deterministic distribution over the fixed pool; the
                    // modulo of the insertion ordinal never changes after a
                    // repo's first chunk, so one repo stays on one worker.
                    worker,
                    pending: Vec::new(),
                    pending_bytes: 0,
                });
                slot.pending_bytes += logical_value_bytes(&item.value);
                slot.pending.push(item);
                if slot.pending.len() >= CHUNK_RECORDS || slot.pending_bytes >= CHUNK_BYTES {
                    let chunk = std::mem::take(&mut slot.pending);
                    slot.pending_bytes = 0;
                    // A full worker queue only backpressures the demultiplexer
                    // — the worker keeps draining its own queue, so this
                    // await cannot deadlock.
                    if worker_txs[slot.worker]
                        .send(Chunk {
                            repository: repo.clone(),
                            items: chunk,
                        })
                        .await
                        .is_err()
                    {
                        failure.get_or_insert(record::load(format!(
                            "record loader for '{repo}' stopped accepting chunks"
                        )));
                        break;
                    }
                }
            }
            Some(_) => continue,
            None => break,
        }
    }
    // Flush every repository's final (sub-threshold) chunk, then close the
    // worker queues (the workers finish their tails) and join all of them so
    // no loader outlives the attempt even on the failure path.
    if failure.is_none() {
        for (repo, slot) in channels.iter_mut() {
            if slot.pending.is_empty() {
                continue;
            }
            let chunk = std::mem::take(&mut slot.pending);
            slot.pending_bytes = 0;
            if worker_txs[slot.worker]
                .send(Chunk {
                    repository: repo.clone(),
                    items: chunk,
                })
                .await
                .is_err()
            {
                failure.get_or_insert(record::load(format!(
                    "record loader for '{repo}' stopped accepting chunks"
                )));
                break;
            }
        }
    }
    drop(channels);
    drop(worker_txs);
    let mut totals = Totals::default();
    for handle in handles {
        match handle.await {
            Ok(Ok(loads)) => {
                for (_, load) in loads {
                    totals.merge(load);
                }
            }
            Ok(Err(error)) => {
                failure.get_or_insert(error);
            }
            Err(join) => {
                failure.get_or_insert(record::load(format!("loader task failed: {join}")));
            }
        }
    }
    if let Some(error) = failure {
        return Err(error);
    }
    Ok(ParallelLoad {
        records: totals.records,
        interners: totals.interners,
        tx_commits: totals.tx_commits,
        peak_staged_bytes: totals.peak_staged_bytes,
    })
}

/// One repository's completed load: its interner (final persist runs in the
/// stage driver) and its counters.
struct RepoLoad {
    interners: BTreeMap<String, InternerManager>,
    records: u64,
    tx_commits: u64,
    peak_staged_bytes: u64,
}

/// Rough byte size of a record value, used only to bound a channel chunk's
/// memory before the worker's decode.
fn logical_value_bytes(value: &LogicalValue) -> usize {
    match value {
        LogicalValue::Null | LogicalValue::Bool(_) => 1,
        LogicalValue::Int(_) | LogicalValue::F64(_) => 8,
        LogicalValue::Str(text) => text.len(),
        LogicalValue::Bin(bytes) => bytes.len(),
        LogicalValue::List(items) => items.iter().map(logical_value_bytes).sum(),
        LogicalValue::Map(fields) => fields
            .iter()
            .map(|(key, value)| key.len() + logical_value_bytes(value))
            .sum(),
        _ => 16,
    }
}

#[derive(Default)]
struct Totals {
    records: u64,
    interners: BTreeMap<String, InternerManager>,
    tx_commits: u64,
    peak_staged_bytes: u64,
}

impl Totals {
    fn merge(&mut self, load: RepoLoad) {
        self.records += load.records;
        self.interners.extend(load.interners);
        self.tx_commits += load.tx_commits;
        self.peak_staged_bytes = self.peak_staged_bytes.max(load.peak_staged_bytes);
    }
}

/// One pool worker: consumes its chunk queue FIFO and loads every chunk's
/// repository through the exact serial record-load path. `LoadCaches` is
/// keyed by repository, so one worker owning several repositories keeps
/// their order/duplicate state and transactions independent; because a
/// repository is never split across workers, its chunks still arrive — and
/// are applied — strictly in dump order. On queue close the worker commits
/// each repository it owns (the tail commit) and reports per-repo results.
/// `fault` is the doc(hidden) test seam that injects a chunk failure after
/// the stream is consumed.
async fn loader_worker(
    mut rx: mpsc::Receiver<Chunk>,
    db: DbInstance,
    cap_bytes: u64,
    cancel: CancellationToken,
    fault: Option<String>,
) -> Result<BTreeMap<String, RepoLoad>, LogicalImportError> {
    let mut caches = record::LoadCaches::default();
    let mut context = record::LoadContext::new(None, cap_bytes);
    // Per-repo counters, attributed while the chunks are applied (the
    // context's own stats are cumulative across the worker's repositories).
    let mut repos: BTreeMap<String, (u64, u64, u64)> = BTreeMap::new();
    while let Some(chunk) = rx.recv().await {
        let before_records = context.stats.records;
        let before_tx = context.stats.tx_commits;
        let owned = repos.entry(chunk.repository.clone()).or_default();
        for item in chunk.items {
            if cancel.is_cancelled() {
                return Err(LogicalImportError::Cancelled);
            }
            record::load_record(&db, item, &mut caches, &cancel, &mut context).await?;
        }
        owned.0 += context.stats.records - before_records;
        owned.1 += context.stats.tx_commits - before_tx;
        owned.2 = owned.2.max(context.stats.peak_staged_bytes);
    }
    if cancel.is_cancelled() {
        return Err(LogicalImportError::Cancelled);
    }
    let mut loads = BTreeMap::new();
    for (repo, (records, tx_commits, peak_staged_bytes)) in repos {
        if fault.as_deref() == Some(repo.as_str()) {
            return Err(record::load(format!(
                "injected parallel chunk failure for repository '{repo}'"
            )));
        }
        let before_tx = context.stats.tx_commits;
        record::commit_remaining(&repo, &mut caches, &mut context, &cancel).await?;
        let tx_commits = tx_commits + (context.stats.tx_commits - before_tx);
        let interners = caches
            .interners
            .remove(&repo)
            .map(|interner| BTreeMap::from([(repo.clone(), interner)]))
            .unwrap_or_default();
        loads.insert(
            repo,
            RepoLoad {
                interners,
                records,
                tx_commits,
                peak_staged_bytes,
            },
        );
    }
    Ok(loads)
}
