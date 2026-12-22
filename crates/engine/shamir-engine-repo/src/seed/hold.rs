//! Source-side hold that keeps a replica's first load resumable.
//!
//! A replica that loads a seed taken at source version `V` needs every journal
//! version from `V + 1`. Journal rows are never purged; what takes them away is
//! a recovery gap certified by WAL retention overflow (`declare_gap`). While a
//! hold is live, retention certifies no gap at or above its floor. The hold is
//! durable (the source restarts between export and catch-up), renewed by the
//! replica's pulls, released when the replica reaches the head, and expires on
//! its own so that a dead replica cannot hold the source forever.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use bytes::Bytes;
use futures::StreamExt;
use serde::{Deserialize, Serialize};
use shamir_storage::error::{DbError, DbResult};
use shamir_storage::types::{RecordKey, Store};

use crate::record_blob;

const HOLD_PREFIX: &str = "__meta__/seed_source/hold/";
const MAX_HOLD_RECORD_BYTES: usize = 4 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeedHold {
    /// Manifest digest of the seed; the artifact id while the export runs.
    pub id: String,
    /// First source version the replica still needs.
    pub floor: u64,
    /// Lifetime granted by the export and by every renewal.
    pub ttl_secs: u64,
    pub expires_at_ms: u64,
    /// Set until the export publishes its manifest.
    pub exporting: bool,
}

impl SeedHold {
    pub const DEFAULT_HOURS: u32 = 72;
    pub const MAX_HOURS: u32 = 720;

    pub fn new(id: impl Into<String>, floor: u64, ttl_secs: u64, now_ms: u64) -> Self {
        Self {
            id: id.into(),
            floor,
            ttl_secs,
            expires_at_ms: now_ms.saturating_add(ttl_secs.saturating_mul(1000)),
            exporting: false,
        }
    }

    /// Wall clock in Unix milliseconds: expiry has to survive restarts.
    pub fn now_ms() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| {
                u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
            })
    }

    pub fn is_live(&self, now_ms: u64) -> bool {
        now_ms < self.expires_at_ms
    }

    pub async fn save(&self, store: &Arc<dyn Store>) -> DbResult<()> {
        let bytes = record_blob::encode(self)
            .map_err(|error| DbError::Codec(format!("seed hold: {error}")))?;
        store.set(key(&self.id), Bytes::from(bytes)).await?;
        store.flush().await
    }

    pub async fn load(store: &Arc<dyn Store>, id: &str) -> DbResult<Option<Self>> {
        match store.get(key(id)).await {
            Ok(bytes) => decode(&bytes).map(Some),
            Err(DbError::NotFound(_)) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// `true` when a hold with this id existed.
    pub async fn release(store: &Arc<dyn Store>, id: &str) -> DbResult<bool> {
        let existed = store.remove(key(id)).await?;
        if existed {
            store.flush().await?;
        }
        Ok(existed)
    }

    /// Every stored hold, expired ones included.
    pub async fn list(store: &Arc<dyn Store>) -> DbResult<Vec<Self>> {
        let mut stream = store.scan_prefix_stream(Bytes::from_static(HOLD_PREFIX.as_bytes()), 64);
        let mut holds = Vec::new();
        while let Some(batch) = stream.next().await {
            for (_, bytes) in batch? {
                holds.push(decode(&bytes)?);
            }
        }
        Ok(holds)
    }

    /// Lowest floor among the live holds; expired ones are removed.
    pub async fn live_floor(store: &Arc<dyn Store>, now_ms: u64) -> DbResult<Option<u64>> {
        let mut floor: Option<u64> = None;
        for hold in Self::list(store).await? {
            if hold.is_live(now_ms) {
                floor = Some(floor.map_or(hold.floor, |lowest| lowest.min(hold.floor)));
            } else if Self::release(store, &hold.id).await? {
                log::warn!(
                    "seed hold {} expired; the source no longer keeps versions from {} \
                     for that replica",
                    hold.id,
                    hold.floor
                );
            }
        }
        Ok(floor)
    }

    /// A pull from `from_version` by the replica that owns hold `id`, against a
    /// source whose settled head is `head`. Unknown ids are ignored.
    pub async fn renew(
        store: &Arc<dyn Store>,
        id: &str,
        from_version: u64,
        head: u64,
        now_ms: u64,
    ) -> DbResult<()> {
        let Some(mut hold) = Self::load(store, id).await? else {
            return Ok(());
        };
        if !hold.is_live(now_ms) {
            Self::release(store, id).await?;
            log::warn!("seed hold {id} expired before the replica renewed it");
        } else if from_version > head {
            Self::release(store, id).await?;
            log::info!("seed hold {id} released: the replica reached version {head}");
        } else {
            let lifetime_ms = hold.ttl_secs.saturating_mul(1000);
            // One durable write per 1/16 of the lifetime, not one per pull.
            if hold.expires_at_ms - now_ms < lifetime_ms - lifetime_ms / 16 {
                hold.floor = hold.floor.max(from_version);
                hold.expires_at_ms = now_ms.saturating_add(lifetime_ms);
                hold.save(store).await?;
            }
        }
        Ok(())
    }
}

fn key(id: &str) -> RecordKey {
    RecordKey::from_slice(format!("{HOLD_PREFIX}{id}").as_bytes())
}

fn decode(bytes: &[u8]) -> DbResult<SeedHold> {
    record_blob::decode(bytes, MAX_HOLD_RECORD_BYTES)
        .map_err(|error| DbError::Codec(format!("seed hold: {error}")))
}
