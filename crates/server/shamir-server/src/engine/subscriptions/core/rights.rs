//! Whether a live subscription may still read what it delivers. Checked at
//! activation and again before a delivery once the catalogue has moved, so a
//! chmod, chown, chgrp or membership change ends the subscriptions it shuts
//! out and no others.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use shamir_db::access::{Action, Actor, ResourcePath};
use shamir_db::ShamirDb;
use shamir_query_types::subscribe::source::SubscriptionSource;
use shamir_tx::RepoTxGate;

/// Read rights of one subscription. An unchanged catalogue costs two atomic
/// loads per delivery; no other subscription or session is looked at.
pub(crate) struct SourceRights<'a> {
    db: &'a ShamirDb,
    db_name: &'a str,
    actor: &'a Actor,
    sources: &'a [SubscriptionSource],
    /// `None`: the positions are unreadable, so every delivery re-checks.
    catalogue: Option<Arc<RepoTxGate>>,
    /// Catalogue positions the rights are known to hold at.
    held_at: [AtomicU64; 2],
}

impl<'a> SourceRights<'a> {
    /// Takes the catalogue positions: authorize the sources after this, so
    /// that a change made meanwhile is seen at the next delivery.
    pub(crate) async fn new(
        db: &'a ShamirDb,
        db_name: &'a str,
        actor: &'a Actor,
        sources: &'a [SubscriptionSource],
    ) -> Self {
        let catalogue = db.catalogue_gate().await;
        let [published, settled] = positions(catalogue.as_deref()).unwrap_or_default();
        Self {
            db,
            db_name,
            actor,
            sources,
            catalogue,
            held_at: [AtomicU64::new(published), AtomicU64::new(settled)],
        }
    }

    /// Whether every source is still readable.
    pub(crate) async fn hold(&self) -> bool {
        let now = positions(self.catalogue.as_deref());
        let held_at = [
            self.held_at[0].load(Ordering::Acquire),
            self.held_at[1].load(Ordering::Acquire),
        ];
        if now == Some(held_at) {
            return true;
        }
        for source in self.sources {
            let path = ResourcePath::Table {
                db: self.db_name.to_string(),
                store: source.table.repo.clone(),
                table: source.table.table.clone(),
            };
            if self
                .db
                .authorize_access(self.actor, &path, Action::Read)
                .await
                .is_err()
            {
                return false;
            }
        }
        if let Some([published, settled]) = now {
            self.held_at[0].store(published, Ordering::Release);
            self.held_at[1].store(settled, Ordering::Release);
        }
        true
    }
}

/// Publication alone misses a commit that lands under an already published
/// one; the settled floor moves for that.
fn positions(catalogue: Option<&RepoTxGate>) -> Option<[u64; 2]> {
    catalogue.map(|gate| [gate.last_committed(), gate.visible_floor()])
}
