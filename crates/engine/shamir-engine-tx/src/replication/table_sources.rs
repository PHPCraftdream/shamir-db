//! Which source table each replica table follows.

use std::sync::Arc;

use shamir_collections::TFxMap;
use shamir_storage::error::{DbError, DbResult};
use shamir_storage::types::{RecordKey, Store};

use crate::meta::{MetaEnvelope, MetaKey};

/// `(table, source incarnation, replica incarnation it was taken into)`.
type Row = (String, [u8; 16], Option<[u8; 16]>);

pub(super) struct TableSources {
    by_table: TFxMap<String, ([u8; 16], Option<[u8; 16]>)>,
    changed: bool,
}

impl TableSources {
    pub(super) async fn load(store: &Arc<dyn Store>) -> DbResult<Self> {
        let rows: Vec<Row> = match store.get(key()).await {
            Ok(bytes) => MetaEnvelope::open_exact(&bytes)
                .map_err(|error| DbError::Codec(format!("replication table sources: {error}")))?,
            Err(DbError::NotFound(_)) => Vec::new(),
            Err(error) => return Err(error),
        };
        Ok(Self {
            by_table: rows
                .into_iter()
                .map(|(table, source, replica)| (table, (source, replica)))
                .collect(),
            changed: false,
        })
    }

    /// Takes one event's source incarnations. `Err(table)`: the source table
    /// behind `table` changed while ours did not, and nothing was taken. A
    /// table of ours that was re-created follows whatever arrives next.
    pub(super) fn take(
        &mut self,
        event: &[(String, [u8; 16])],
        replica: impl Fn(&str) -> Option<[u8; 16]>,
    ) -> Result<(), String> {
        for (table, source) in event {
            if let Some((taken, into)) = self.by_table.get(table) {
                if taken != source && *into == replica(table) {
                    return Err(table.clone());
                }
            }
        }
        for (table, source) in event {
            let binding = (*source, replica(table));
            if self.by_table.get(table) != Some(&binding) {
                self.by_table.insert(table.clone(), binding);
                self.changed = true;
            }
        }
        Ok(())
    }

    pub(super) async fn save(&self, store: &Arc<dyn Store>) -> DbResult<()> {
        if !self.changed {
            return Ok(());
        }
        let mut rows: Vec<Row> = self
            .by_table
            .iter()
            .map(|(table, (source, replica))| (table.clone(), *source, *replica))
            .collect();
        rows.sort_unstable();
        let bytes = MetaEnvelope::new(rows)
            .encode()
            .map_err(|error| DbError::Codec(format!("replication table sources: {error}")))?;
        store.set(key(), bytes.into()).await?;
        store.flush().await
    }
}

fn key() -> RecordKey {
    RecordKey::from_slice(MetaKey::ReplicationSources.as_record_id().as_bytes())
}
