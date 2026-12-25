use crate::error::{DbError, DbResult};
use crate::types::{KvOp, RecordKey};
use bytes::Bytes;
use fjall::{Database, Keyspace};
use shamir_types::types::record_id::RecordId;
use std::io;
use std::sync::Arc;
use std::thread::JoinHandle;
use tokio::runtime::{Handle, RuntimeFlavor};
use tokio::sync::{mpsc, oneshot};
use tokio::task;

#[cfg(test)]
use super::write_worker_test_seam;

// ============================================================================
// Write worker (task #536) — one dedicated OS thread per open Database that
// serializes the writes with NO embedded read (insert / transact) of all its
// stores (#2552).
//
// Why writes but NOT reads: fjall 3.1.13 `Keyspace::insert`/`remove` and
// `WriteBatch::commit` hold the per-Database journal-writer `Mutex` for the
// journal write and the memtable apply. Outside it, and so parallel across
// threads before #2552, are only the key/value copies and the backpressure
// after the write; the latter can sleep while a keyspace is stalled, which
// now delays the queued writes of every store. Reads, by contrast, clone an immutable snapshot under
// a brief shared lock and then proceed lock-free, so many threads read a hot
// keyspace truly in parallel; funnelling reads through one worker would cap a
// hot table's read throughput at a single thread's serial rate. Reads
// therefore stay on the existing per-op `spawn_blocking` path, untouched.
// See `docs/dev-artifacts/design/fjall-worker-loop-524-findings.md` for the full analysis.
//
// Why `set`/`remove` are NOT routed here (measured, not assumed): both embed
// a `contains_key` READ (to derive the `Store` trait's `bool` "existed"
// return) before their write. Benched under 8×-cache-size cold data + 32-way
// fan-out (`benches/storage_fjall_write_worker.rs`): routing `set` through
// this worker regressed it ~1.45× (1,124,693 -> 1,630,982 ns/op) — the
// embedded cold `contains_key` reads, previously overlapped across the
// `spawn_blocking` pool, got serialized onto one thread, exactly the
// read-parallelism hazard `docs/dev-artifacts/design/fjall-worker-loop-524-findings.md`
// warned about, just resurfacing through the read embedded inside a write op
// instead of a bare read op. `insert` has no such embedded read (the id is
// freshly generated, no pre-check) and benched ~1.7× faster
// (1,113,187 -> 663,637 ns/op); `transact` shares that no-embedded-read shape.
// So `set`/`remove` stay on `spawn_blocking`, unchanged from before this task.
// ============================================================================

/// A unit of write work submitted to the [`WriteWorker`]. Each variant
/// carries the op parameters plus a oneshot sender the worker uses to return
/// the result to the awaiting async caller.
///
/// Deliberately does NOT include `set`/`remove` — see the module comment
/// above for the measured reason they stay on `spawn_blocking` instead.
pub(super) enum WriteJob {
    /// `insert(value)` — generates a fresh key on the worker, returns it.
    Insert {
        keyspace: Keyspace,
        value: Bytes,
        reply: oneshot::Sender<DbResult<RecordKey>>,
    },
    /// `transact(ops)` — mixed-op batch.
    Transact {
        keyspace: Keyspace,
        ops: Vec<KvOp>,
        reply: oneshot::Sender<DbResult<()>>,
    },
    /// Holds the thread until `release` is sent or dropped.
    #[cfg(test)]
    Park {
        entered: oneshot::Sender<()>,
        release: std::sync::mpsc::Receiver<()>,
    },
}

/// Bound chosen well above realistic in-flight write fan-out.
const QUEUE_DEPTH: usize = 1024;

/// Owns the dedicated write thread and the channel into it. One per open
/// Database. On drop the sender is closed and the thread is joined so the
/// worker is reaped deterministically.
///
/// The thread holds only the `Database` and the keyspaces inside queued jobs,
/// never the owner of this struct, so it cannot drop (and join) itself.
pub(super) struct WriteWorker {
    /// `Option` so `Drop` can close the channel (take → drop) BEFORE joining
    /// the thread; joining while the sender is still open would deadlock.
    tx: Option<mpsc::Sender<WriteJob>>,
    handle: Option<JoinHandle<()>>,
}

impl WriteWorker {
    /// Spawn the worker thread. It drains jobs one-at-a-time in channel
    /// admission order. Concurrent invocation order is not guaranteed; await
    /// preceding writes when ordering matters. Other write routes and
    /// repository batches are not sequenced by this worker.
    ///
    /// The channel is bounded so a burst of submitters applies backpressure;
    /// waiting submitters are admitted first come, first served.
    pub(super) fn spawn(db: Arc<Database>) -> io::Result<Self> {
        let (tx, rx) = mpsc::channel(QUEUE_DEPTH);

        let handle = std::thread::Builder::new()
            .name("fjall-write-worker".to_string())
            .spawn(move || Self::run(rx, db))?;

        Ok(Self {
            tx: Some(tx),
            handle: Some(handle),
        })
    }

    /// The live sender. `tx` is only ever `None` inside `Drop`, so this never
    /// panics in practice.
    pub(super) fn sender(&self) -> &mpsc::Sender<WriteJob> {
        self.tx
            .as_ref()
            .expect("fjall write worker sender used after drop")
    }

    /// The drain loop. Exits when the sender is dropped and the queue is
    /// empty. A dropped reply receiver (caller went away) is ignored.
    fn run(mut rx: mpsc::Receiver<WriteJob>, db: Arc<Database>) {
        while let Some(job) = rx.blocking_recv() {
            match job {
                WriteJob::Insert {
                    keyspace,
                    value,
                    reply,
                } => {
                    let _ = reply.send(exec_insert(&keyspace, value));
                }
                WriteJob::Transact {
                    keyspace,
                    ops,
                    reply,
                } => {
                    let _ = reply.send(exec_transact(&db, &keyspace, ops));
                }
                #[cfg(test)]
                WriteJob::Park { entered, release } => {
                    let _ = entered.send(());
                    let _ = release.recv();
                }
            }
        }
    }
}

/// Submit a job to the worker and await its oneshot reply.
///
/// Worker-gone (closed channel) and dropped-reply failures map onto
/// `DbError::Internal`, matching the old `spawn_blocking` path's
/// `JoinError → DbError::Internal` mapping so error shapes are unchanged.
///
/// RV-STORAGE-9E9A0A71: admission never blocks the executing runtime thread —
/// a full queue parks this TASK in the channel's FIFO wait list.
pub(super) async fn submit<T>(
    tx: &mpsc::Sender<WriteJob>,
    build: impl FnOnce(oneshot::Sender<DbResult<T>>) -> WriteJob,
) -> DbResult<T> {
    let closed =
        || DbError::Internal("fjall write worker channel closed (worker thread gone)".to_string());
    let permit = match tx.try_reserve() {
        Ok(permit) => permit,
        Err(mpsc::error::TrySendError::Closed(())) => return Err(closed()),
        Err(mpsc::error::TrySendError::Full(())) => {
            #[cfg(test)]
            write_worker_test_seam::notify_submit_full_for_tests();
            tx.reserve().await.map_err(|_| closed())?
        }
    };
    let (reply_tx, reply_rx) = oneshot::channel();
    permit.send(build(reply_tx));
    match reply_rx.await {
        Ok(result) => result,
        Err(_) => Err(DbError::Internal(
            "fjall write worker dropped reply (worker thread gone)".to_string(),
        )),
    }
}

impl Drop for WriteWorker {
    fn drop(&mut self) {
        // Close the channel FIRST so the drain loop exits, THEN join. Queued
        // jobs are drained before the loop sees the closed channel.
        drop(self.tx.take());
        if let Some(handle) = self.handle.take() {
            // A panic inside the worker would surface here as an `Err`; ignore
            // it rather than double-panic during unwind.
            join_off_the_runtime(handle);
        }
    }
}

/// Join a thread that may still be writing. A multi-thread runtime first hands
/// this worker's other tasks to another thread.
pub(super) fn join_off_the_runtime(handle: JoinHandle<()>) {
    let on_worker =
        Handle::try_current().is_ok_and(|rt| rt.runtime_flavor() == RuntimeFlavor::MultiThread);
    let join = move || {
        let _ = handle.join();
    };
    if on_worker {
        task::block_in_place(join);
    } else {
        join();
    }
}

/// Execute `insert` synchronously on the worker thread. Mirrors the exact
/// logic the old per-op `spawn_blocking` closure ran.
fn exec_insert(keyspace: &Keyspace, value: Bytes) -> DbResult<RecordKey> {
    // RecordId::new uses a timestamp and 64-bit Xoshiro random tail; see
    // the canonical RecordId type. No collision probe is made: uniqueness is
    // probabilistic and a collision overwrites the existing value. Under an
    // equal-timestamp, independent uniform-tail model, a pair collides with
    // probability 2^-64; this is not a uniform random 128-bit identifier.
    let id = RecordId::new();
    let key = RecordKey::from_slice(id.as_bytes());
    keyspace
        .insert(&key[..], &*value)
        .map_err(|e| DbError::Storage(e.to_string()))?;
    Ok(key)
}

/// Execute `transact` synchronously on the worker thread — native atomic
/// `OwnedWriteBatch` commit.
///
/// RV-STORAGE-EC3A171B: fjall < 3.1.7 discarded `journal_writer.write_batch`'s
/// Result inside `WriteBatch::commit`, so a batch could be acknowledged with
/// an incomplete journal suffix. fjall >= 3.1.7 propagates the error and
/// poisons the database; the locked version is pinned by
/// `journal_error_lock_tests` so a lockfile downgrade fails CI.
fn exec_transact(db: &Arc<Database>, keyspace: &Keyspace, ops: Vec<KvOp>) -> DbResult<()> {
    let mut batch = db.batch();
    for op in ops {
        match op {
            KvOp::Set(k, v) => batch.insert(keyspace, k.as_ref(), v.as_ref()),
            KvOp::Remove(k) => batch.remove(keyspace, k.as_ref()),
        }
    }
    batch
        .commit()
        .map_err(|e| DbError::Storage(format!("Fjall batch commit: {}", e)))?;
    Ok(())
}
