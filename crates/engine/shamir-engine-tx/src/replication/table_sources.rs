//! Which source table each replica table follows.

use std::sync::Arc;

use shamir_collections::TFxMap;
use shamir_storage::error::{DbError, DbResult};
use shamir_storage::types::{RecordKey, Store};

use crate::meta::{MetaEnvelope, MetaKey};
use crate::tx::commit::core::RepoCore;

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
            self.bind(table, *source, replica(table));
        }
        Ok(())
    }

    fn bind(&mut self, table: &str, source: [u8; 16], replica: Option<[u8; 16]>) {
        let binding = (source, replica);
        if self.by_table.get(table) != Some(&binding) {
            self.by_table.insert(table.to_owned(), binding);
            self.changed = true;
        }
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

/// Records, in a seed image before it is published, the source tables its
/// rows were copied from: each replica table follows that one.
pub async fn record_seeded_sources(
    info: &Arc<dyn Store>,
    sources: &[(String, [u8; 16])],
    replica: impl Fn(&str) -> Option<[u8; 16]>,
) -> DbResult<()> {
    let mut followed = TableSources::load(info).await?;
    for (table, source) in sources {
        followed.bind(table, *source, replica(table));
    }
    followed.save(info).await
}

/// Records, for the replica tables nothing is recorded about, the source
/// table each follows. The caller knows the replica holds nothing older than
/// those source tables.
pub async fn follow_source_tables(repo: &RepoCore, sources: &[(String, [u8; 16])]) -> DbResult<()> {
    // The same admissions as an apply.
    let _admission_lease = repo.commit_admission().try_acquire().map_err(|_| {
        DbError::Conflict("commit admission closed; follower record refused".to_string())
    })?;
    let _permit = repo
        .write_domain()
        .admit()
        .await
        .map_err(|error| DbError::Internal(error.to_string()))?;
    let _marker = repo.marker_write_mutex().lock().await;
    let info = repo.tx_info_store().await?;
    let mut followed = TableSources::load(&info).await?;
    for (table, source) in sources {
        if !repo.has_table(table) {
            continue;
        }
        let replica = repo.table_incarnation(table).map(|id| id.0);
        if followed
            .by_table
            .get(table)
            .is_none_or(|(_, into)| *into != replica)
        {
            followed.bind(table, *source, replica);
        }
    }
    followed.save(&info).await
}

/// The replica tables that hold rows while nothing records which source table
/// they follow: whether the source replaced one before now cannot be told.
pub async fn unrecorded_tables(repo: &RepoCore) -> DbResult<Vec<String>> {
    let info = repo.tx_info_store().await?;
    let followed = TableSources::load(&info).await?;
    let mut names = repo.list_table_names();
    names.retain(|table| !followed.by_table.contains_key(table));
    names.sort_unstable();
    let mut holding = Vec::with_capacity(names.len());
    for table in names {
        if repo.get_table_unfenced(&table).await?.count().await? > 0 {
            holding.push(table);
        }
    }
    Ok(holding)
}

fn key() -> RecordKey {
    RecordKey::from_slice(MetaKey::ReplicationSources.as_record_id().as_bytes())
}
