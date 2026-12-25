//! The write thread of one open `Database`, shared by its stores.
use super::worker::WriteWorker;
use crate::error::{DbError, DbResult};
use fjall::Database;
use std::io;
#[cfg(any(test, feature = "test-util"))]
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};

#[cfg(test)]
pub(super) type WorkerSpawn = dyn Fn(Arc<Database>) -> io::Result<WriteWorker> + Send + Sync;

#[derive(Debug)]
struct WorkerStartError(Arc<io::Error>);

impl std::fmt::Display for WorkerStartError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(&self.0, f)
    }
}

impl std::error::Error for WorkerStartError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(self.0.as_ref())
    }
}

/// Held by the repository and every store it handed out; the last holder to
/// drop ends the thread.
///
/// The thread is spawned LAZILY on the first `insert`/`transact`, so a
/// database that only sees `set`/`remove`/reads has none.
pub(super) struct SharedWriter {
    // Field order matters: the thread is joined before `db` is released.
    worker: OnceLock<Result<WriteWorker, Arc<io::Error>>>,
    db: Arc<Database>,
    #[cfg(test)]
    spawn_worker: Option<Box<WorkerSpawn>>,
    #[cfg(any(test, feature = "test-util"))]
    threads_started: AtomicUsize,
}

impl SharedWriter {
    pub(super) fn new(db: Arc<Database>) -> Self {
        Self {
            worker: OnceLock::new(),
            db,
            #[cfg(test)]
            spawn_worker: None,
            #[cfg(any(test, feature = "test-util"))]
            threads_started: AtomicUsize::new(0),
        }
    }

    #[cfg(test)]
    pub(super) fn with_spawn(db: Arc<Database>, spawn: Box<WorkerSpawn>) -> Self {
        Self {
            spawn_worker: Some(spawn),
            ..Self::new(db)
        }
    }

    #[cfg(any(test, feature = "test-util"))]
    pub(super) fn threads_started(&self) -> usize {
        self.threads_started.load(Ordering::Acquire)
    }

    fn spawn(&self) -> io::Result<WriteWorker> {
        #[cfg(test)]
        if let Some(spawn) = &self.spawn_worker {
            return spawn(self.db.clone());
        }
        WriteWorker::spawn(self.db.clone())
    }

    /// Spawn on first call, or return the running thread. A failed spawn is
    /// cached and reported to every later caller.
    pub(super) fn worker(&self) -> DbResult<&WriteWorker> {
        let result = self.worker.get_or_init(|| {
            let spawned = self.spawn().map_err(Arc::new);
            #[cfg(any(test, feature = "test-util"))]
            if spawned.is_ok() {
                self.threads_started.fetch_add(1, Ordering::AcqRel);
            }
            spawned
        });
        result.as_ref().map_err(|error| {
            DbError::Io(io::Error::new(
                error.kind(),
                WorkerStartError(Arc::clone(error)),
            ))
        })
    }
}
