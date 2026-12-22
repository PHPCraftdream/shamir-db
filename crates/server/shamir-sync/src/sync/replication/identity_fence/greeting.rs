//! One follower loop's Hello: the identity fence and the table listing. The
//! loop asks again until a Hello has been accepted.

use std::sync::Arc;

use shamir_db::engine::repo::SeedReceipt;
use shamir_db::storage::types::Store;
use shamir_db::ShamirDb;
use shamir_query_types::wire::repl::ReplResponse;
use tokio_util::sync::CancellationToken;
use tracing::warn;

use super::checks;
use super::followed_tables::FollowedTables;
use super::trusted_tables::TrustedTables;
use crate::replication::error::ReplError;
use crate::replication::source;
use crate::replication::source::{leader_epoch_of, ReplSource};

pub(crate) struct Greeting<'a> {
    pub(crate) db: &'a ShamirDb,
    pub(crate) db_name: &'a str,
    pub(crate) repo_name: &'a str,
    pub(crate) node_id: &'a str,
    pub(crate) source: &'a dyn ReplSource,
    pub(crate) receipt: Option<&'a SeedReceipt>,
    /// Test seam: the store the identity fence uses instead of the repository's.
    pub(crate) info_override: Option<&'a Arc<dyn Store>>,
    pub(crate) identity_fence: bool,
    /// A Hello has been accepted.
    pub(crate) accepted: bool,
    /// The accepted Hello's listing, until it is recorded.
    pub(crate) followed: Option<FollowedTables>,
    pub(crate) trust: TrustedTables,
}

impl Greeting<'_> {
    /// Sends one Hello and takes what it says into `max_seen_epoch` and this
    /// greeting. A transport failure leaves `accepted` false; a fencing refusal
    /// is returned and ends the loop.
    pub(crate) async fn ask(
        &mut self,
        max_seen_epoch: &mut u64,
        cancel: &CancellationToken,
    ) -> Result<(), ReplError> {
        // Cancellation-aware: a stop must not wait for a slow or silent upstream
        // (the production request timeout is 35 s).
        let reply = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Ok(()),
            reply = self.source.hello(self.node_id) => reply,
        };
        let reply = match reply {
            Ok(reply) => reply,
            // A hello that already trips fencing is fatal.
            Err(e @ ReplError::StaleLeaderEpoch { .. })
            | Err(e @ ReplError::Seed(_))
            | Err(e @ ReplError::UpstreamKeyMismatch { .. })
            | Err(e @ ReplError::IdentityMismatch { .. }) => return Err(e),
            Err(e) => {
                warn!(
                    node_id = %self.node_id,
                    error = %e,
                    "follower_loop: hello failed; will ask again"
                );
                return Ok(());
            }
        };
        self.fence(&reply).await?;
        let epoch = leader_epoch_of(&reply);
        if epoch < *max_seen_epoch {
            return Err(ReplError::StaleLeaderEpoch {
                observed: epoch,
                max_seen: *max_seen_epoch,
            });
        }
        *max_seen_epoch = epoch;
        self.accepted = true;
        self.followed = FollowedTables::from_hello(&reply, self.db_name, self.repo_name);
        self.trust.listed(self.followed.as_ref());
        Ok(())
    }

    /// S5c-X PR7: universal identity fence — verify the recorded
    /// (lineage, history_epoch) on EVERY Hello, before anything it says is used.
    async fn fence(&self, reply: &ReplResponse) -> Result<(), ReplError> {
        if !self.identity_fence {
            source::seed::fence::fence_hello(self.receipt, reply)?;
            return Ok(());
        }
        match self.info_override {
            Some(info) => {
                checks::fence_hello_identity(
                    info,
                    self.db_name,
                    self.repo_name,
                    reply,
                    self.receipt,
                )
                .await
            }
            None => {
                checks::fence_hello_recorded(
                    self.db,
                    self.db_name,
                    self.repo_name,
                    reply,
                    self.receipt,
                )
                .await
            }
        }
    }
}
