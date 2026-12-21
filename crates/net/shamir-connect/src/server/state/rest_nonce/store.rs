//! Concurrent one-use REST nonce store, keyed by session family.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use scc::hash_map::Entry;
use scc::HashMap;
use shamir_collections::THasher;
use thiserror::Error;

use crate::common::handle::{SessionHandle, SessionIdentity};
use crate::server::family::cell::AdmissionPermit;
use crate::server::family::error::FamilyError;
use crate::server::family::store::SessionFamilyStore;

use super::audience::is_rest_audience;
use super::layout::{MAX_OUTSTANDING_REST_NONCES, REST_NONCE_TTL_NS};
use super::nonce::{RestNonce, RestNonceRecord};

/// REST nonce issuance/consumption failures.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum RestNonceError {
    /// Session family store failure.
    #[error("session family: {0}")]
    Family(#[from] FamilyError),
    /// Rest nonce cap reached for family.
    #[error("rest nonce cap reached for family")]
    CapReached,
    /// Rest nonce unknown or already used.
    #[error("rest nonce unknown or already used")]
    UnknownOrUsed,
    /// Rest nonce expired.
    #[error("rest nonce expired")]
    Expired,
    /// Rest nonce bound to a stale session generation.
    #[error("rest nonce bound to a stale session generation")]
    StaleGeneration,
    /// Audience is not the configured REST audience.
    #[error("audience is not the configured REST audience")]
    WrongAudience,
    /// Rest nonce entropy unavailable.
    #[error("rest nonce entropy unavailable")]
    Entropy,
}

/// Per-family outstanding nonce bucket with an atomic occupancy mirror.
struct NonceBucket {
    /// Outstanding nonces keyed by raw nonce bytes.
    nonces: HashMap<[u8; 32], RestNonceRecord, THasher>,
    /// Atomic occupancy mirror (never `scc::len`).
    count: AtomicUsize,
}

impl NonceBucket {
    fn new() -> Self {
        Self {
            nonces: HashMap::with_hasher(THasher::default()),
            count: AtomicUsize::new(0),
        }
    }

    fn reserve(&self, max: usize) -> Result<CountReservation<'_>, RestNonceError> {
        if max == 0 {
            return Err(RestNonceError::CapReached);
        }
        self.count
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                if n < max {
                    Some(n + 1)
                } else {
                    None
                }
            })
            .map_err(|_| RestNonceError::CapReached)?;
        Ok(CountReservation {
            count: &self.count,
            committed: false,
        })
    }

    fn prune_expired(&self, now_ns: u64) {
        let mut expired = Vec::new();
        self.nonces.iter_sync(|key, record| {
            if now_ns > record.expires_at_ns {
                expired.push(*key);
            }
            true
        });
        for key in expired {
            if self.nonces.remove_sync(&key).is_some() {
                self.count.fetch_sub(1, Ordering::AcqRel);
            }
        }
    }
}

/// Scoped occupancy permit for a nonce bucket.
struct CountReservation<'a> {
    count: &'a AtomicUsize,
    committed: bool,
}

impl CountReservation<'_> {
    fn commit(mut self) {
        self.committed = true;
    }
}

impl Drop for CountReservation<'_> {
    fn drop(&mut self) {
        if !self.committed {
            self.count.fetch_sub(1, Ordering::AcqRel);
        }
    }
}

/// Concurrent one-use REST nonce store keyed by session family identity.
///
/// The occupancy mirror is an atomic counter per family; `scc::HashMap::len`
/// is never used.
pub struct RestNonceStore {
    /// Nonce buckets keyed by internal session identity.
    per_family: HashMap<SessionIdentity, Arc<NonceBucket>, THasher>,
    /// Maximum outstanding nonces per family (clamped to the global cap).
    max_per_family: usize,
    /// Nonce time-to-live in nanoseconds (clamped to the global maximum).
    nonce_ttl_ns: u64,
}

impl core::fmt::Debug for RestNonceStore {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("RestNonceStore")
            .field("max_per_family", &self.max_per_family)
            .field("nonce_ttl_ns", &self.nonce_ttl_ns)
            .finish()
    }
}

impl Default for RestNonceStore {
    fn default() -> Self {
        Self::new()
    }
}

impl RestNonceStore {
    /// Create a store with the default REST nonce limits.
    pub fn new() -> Self {
        Self::with_limits(MAX_OUTSTANDING_REST_NONCES, REST_NONCE_TTL_NS)
    }

    /// Create a store with explicit limits, clamped to the global caps
    /// (at most 32 outstanding nonces, at most 30 seconds TTL).
    pub fn with_limits(max_per_family: usize, nonce_ttl_ns: u64) -> Self {
        Self {
            per_family: HashMap::with_hasher(THasher::default()),
            max_per_family: max_per_family.min(MAX_OUTSTANDING_REST_NONCES),
            nonce_ttl_ns: nonce_ttl_ns.min(REST_NONCE_TTL_NS),
        }
    }

    /// The configured per-family nonce cap.
    pub fn max_per_family(&self) -> usize {
        self.max_per_family
    }

    /// The configured nonce time-to-live in nanoseconds.
    pub fn nonce_ttl_ns(&self) -> u64 {
        self.nonce_ttl_ns
    }

    fn bucket_for(&self, identity: SessionIdentity) -> Arc<NonceBucket> {
        match self.per_family.entry_sync(identity) {
            Entry::Occupied(o) => Arc::clone(o.get()),
            Entry::Vacant(v) => {
                let bucket = Arc::new(NonceBucket::new());
                v.insert_entry(Arc::clone(&bucket));
                bucket
            }
        }
    }

    /// Issue a one-use REST nonce for the live generation of `handle`.
    ///
    /// Requires a canonical REST audience matching the live generation's
    /// audience; a per-family occupancy cap and a TTL bound the issuance.
    pub fn issue(
        &self,
        families: &SessionFamilyStore,
        handle: &SessionHandle,
        expected_audience: &str,
        now_ns: u64,
    ) -> Result<RestNonce, RestNonceError> {
        if !is_rest_audience(expected_audience) {
            return Err(RestNonceError::WrongAudience);
        }
        let permit = families.admit(handle, now_ns)?;
        let snapshot = permit.snapshot();
        let identity = snapshot.internal_identity;
        let handle_digest = snapshot.handle_digest;
        let generation = snapshot.generation.as_u64();
        let generation_nonce = *snapshot.generation_nonce.as_bytes();
        let snapshot_audience = snapshot.audience.clone();
        drop(permit);
        if snapshot_audience != expected_audience {
            return Err(RestNonceError::WrongAudience);
        }
        let bucket = self.bucket_for(identity);
        bucket.prune_expired(now_ns);
        let reservation = bucket.reserve(self.max_per_family)?;
        let expires_at_ns = now_ns.saturating_add(self.nonce_ttl_ns);
        for _ in 0..4 {
            let Ok(nonce) = RestNonce::try_generate() else {
                return Err(RestNonceError::Entropy);
            };
            let record = RestNonceRecord {
                handle_digest,
                generation,
                generation_nonce,
                audience: expected_audience.to_owned(),
                expires_at_ns,
            };
            if bucket.nonces.insert_sync(*nonce.as_bytes(), record).is_ok() {
                reservation.commit();
                return Ok(nonce);
            }
        }
        Err(RestNonceError::Entropy)
    }

    /// Consume a one-use REST nonce, returning a fresh admission permit for
    /// the still-live generation it was issued against.
    ///
    /// Exactly one caller wins the map removal; every other caller of the
    /// same nonce fails with [`RestNonceError::UnknownOrUsed`].
    pub fn consume(
        &self,
        families: &SessionFamilyStore,
        handle: &SessionHandle,
        nonce: &RestNonce,
        expected_audience: &str,
        now_ns: u64,
    ) -> Result<AdmissionPermit, RestNonceError> {
        let initial = families.admit(handle, now_ns)?;
        let snapshot = initial.snapshot();
        let identity = snapshot.internal_identity;
        let snapshot_handle_digest = snapshot.handle_digest;
        let snapshot_generation = snapshot.generation.as_u64();
        let snapshot_generation_nonce = *snapshot.generation_nonce.as_bytes();
        let snapshot_audience = snapshot.audience.clone();
        drop(initial);
        let Some(bucket) = self.per_family.read_sync(&identity, |_, b| Arc::clone(b)) else {
            return Err(RestNonceError::UnknownOrUsed);
        };
        let Some((_, record)) = bucket.nonces.remove_sync(nonce.as_bytes()) else {
            return Err(RestNonceError::UnknownOrUsed);
        };
        bucket.count.fetch_sub(1, Ordering::AcqRel);
        if now_ns > record.expires_at_ns {
            return Err(RestNonceError::Expired);
        }
        if !is_rest_audience(expected_audience)
            || record.audience != expected_audience
            || snapshot_audience != expected_audience
        {
            return Err(RestNonceError::WrongAudience);
        }
        if record.handle_digest != snapshot_handle_digest
            || record.generation != snapshot_generation
            || record.generation_nonce != snapshot_generation_nonce
        {
            return Err(RestNonceError::StaleGeneration);
        }
        let live = families.admit(handle, now_ns)?;
        let live_snapshot = live.snapshot();
        if live_snapshot.internal_identity == identity
            && live_snapshot.handle_digest == record.handle_digest
            && live_snapshot.generation.as_u64() == record.generation
            && live_snapshot.generation_nonce.as_bytes() == &record.generation_nonce
            && live_snapshot.audience == expected_audience
        {
            Ok(live)
        } else {
            Err(RestNonceError::StaleGeneration)
        }
    }

    /// Drop every outstanding nonce for `identity`; returns the occupancy
    /// mirror value at removal time.
    pub fn cancel_family(&self, identity: &SessionIdentity) -> usize {
        if let Some((_, bucket)) = self.per_family.remove_sync(identity) {
            bucket.count.load(Ordering::Acquire)
        } else {
            0
        }
    }

    /// Outstanding nonce count for `identity` (atomic mirror).
    pub fn outstanding_for_family(&self, identity: &SessionIdentity) -> usize {
        self.per_family
            .read_sync(identity, |_, b| b.count.load(Ordering::Acquire))
            .unwrap_or(0)
    }
}
