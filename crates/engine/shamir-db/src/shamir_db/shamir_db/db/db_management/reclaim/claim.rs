//! A new repository directory, removed again unless its creation finishes.

use tokio::task::JoinHandle;

use crate::engine::db_instance::db_instance::DbInstance;
use crate::engine::repo::{DurabilityPolicy, RepoConfig, RepoInstance};
use crate::{DbError, DbResult};

use super::reclaimer::Release;

/// Dropping it before [`keep`](Self::keep) (a failed or cancelled creation)
/// removes what the creation wrote, unless the catalogue already names it.
pub(in crate::shamir_db) struct RepoClaim {
    release: Option<Release>,
    opening: Option<JoinHandle<DbResult<RepoInstance>>>,
}

impl RepoClaim {
    pub(super) fn new(release: Release) -> Self {
        Self {
            release: Some(release),
            opening: None,
        }
    }

    /// Open the repository without registering it. The open runs on its own
    /// task, so a cancelled caller cannot leave one still writing the directory
    /// unwatched.
    pub(in crate::shamir_db) async fn open(
        &mut self,
        config: RepoConfig,
        policy: DurabilityPolicy,
    ) -> DbResult<RepoInstance> {
        let opening = self
            .opening
            .insert(tokio::spawn(Box::pin(DbInstance::build_repo(
                config, policy,
            ))));
        let opened = opening.await;
        self.opening = None;
        let instance =
            opened.map_err(|error| DbError::Internal(format!("repository open: {error}")))??;
        if let (Some(release), Some(probe)) = (self.release.as_mut(), instance.release_probe()) {
            release.wait_for(&[probe]);
        }
        Ok(instance)
    }

    /// The catalogue names the directory now.
    pub(in crate::shamir_db) async fn keep(mut self) {
        if let Some(release) = self.release.take() {
            release.keep().await;
        }
    }
}

impl Drop for RepoClaim {
    fn drop(&mut self) {
        let (Some(release), Some(opening)) = (self.release.take(), self.opening.take()) else {
            return;
        };
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        runtime.spawn(async move {
            drop(opening.await);
            drop(release);
        });
    }
}
