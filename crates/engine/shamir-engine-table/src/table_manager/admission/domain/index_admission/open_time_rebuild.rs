//! Index2 state rebuilt when a table opens reads the rows a reader sees.
//!
//! `__data__` is inert under MVCC: rows live behind the `MvccStore` view, the
//! same one [`TableManager::backfill_record_stream`] scans for CREATE INDEX.

use crate::table_manager::TableManager;
use async_trait::async_trait;
use bytes::Bytes;
use futures::StreamExt;
use shamir_index::kind::IndexKind;
use shamir_index::state::IndexState;
use shamir_storage::error::{DbError, DbResult};
use shamir_storage::types::{RecordKey, Store};
use std::pin::Pin;
use std::sync::Arc;

type RowStream =
    Pin<Box<dyn futures::Stream<Item = DbResult<Vec<(RecordKey, Bytes)>>> + Send + 'static>>;

/// Read-only `Store` face of a versioned table's committed rows: only
/// `iter_stream` works, which is all `IndexBackend::rebuild` calls.
struct CommittedRows {
    mvcc: Arc<shamir_tx::MvccStore>,
}

fn read_only<T>() -> DbResult<T> {
    Err(DbError::Validation(
        "committed-rows view: only iter_stream is supported".into(),
    ))
}

#[async_trait]
impl Store for CommittedRows {
    async fn insert(&self, _value: Bytes) -> DbResult<RecordKey> {
        read_only()
    }

    async fn set(&self, _key: RecordKey, _value: Bytes) -> DbResult<bool> {
        read_only()
    }

    async fn get(&self, _key: RecordKey) -> DbResult<Bytes> {
        read_only()
    }

    async fn remove(&self, _key: RecordKey) -> DbResult<bool> {
        read_only()
    }

    fn iter_stream(&self, batch_size: usize) -> RowStream {
        let mvcc = Arc::clone(&self.mvcc);
        Box::pin(async_stream::stream! {
            if batch_size == 0 {
                return;
            }
            let rows = mvcc.current_stream(batch_size);
            futures::pin_mut!(rows);
            while let Some(batch) = rows.next().await {
                yield batch.map(|batch| {
                    batch
                        .into_iter()
                        .map(|(key, value)| (RecordKey::from_slice(&key), value))
                        .collect()
                });
            }
        })
    }

    fn scan_prefix_stream(&self, _prefix: Bytes, _batch_size: usize) -> RowStream {
        Box::pin(futures::stream::once(async { read_only() }))
    }
}

impl TableManager {
    /// The row source of `restore_on_open`.
    pub(crate) fn index_rebuild_rows(&self) -> Arc<dyn Store> {
        match self.mvcc_store_ref() {
            Some(mvcc) => Arc::new(CommittedRows {
                mvcc: Arc::clone(mvcc),
            }),
            None => Arc::clone(self.table.data_store()),
        }
    }

    /// Call after WAL replay, on a table that had rows replayed: they reached
    /// the version log after the table opened. Vector graphs are not handled
    /// here; the caller re-derives them row by row.
    pub async fn refresh_index2_after_replay(&self) {
        for backend in self.index2_registry.all_backends().await {
            let id = backend.descriptor().id;
            if matches!(backend.descriptor().kind, IndexKind::Vector(_))
                || self.index2_registry.state_of(id).await != Some(IndexState::Ready)
            {
                continue;
            }
            // A backfill of this open read the log before the replay: start over.
            let built_now = self
                .index2_built_this_open
                .get()
                .is_some_and(|ids| ids.contains(&id));
            let result = if built_now {
                match backend.drop_all().await {
                    Ok(()) => self.backfill_index2_backend(backend.as_ref()).await,
                    Err(e) => Err(e),
                }
            } else {
                backend.rebuild(self.index_rebuild_rows()).await
            };
            if let Err(e) = result {
                let reason = format!(
                    "index2 refresh after WAL replay failed for index '{}' (id={id}): {e} — \
                     call TableManager::repair()",
                    backend.descriptor().name
                );
                log::error!("{reason}");
                self.index2_registry.set_failed(id, reason).await;
            }
        }
    }
}
