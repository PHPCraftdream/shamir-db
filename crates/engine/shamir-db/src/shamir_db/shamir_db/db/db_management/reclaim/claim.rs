//! A new repository directory, removed again unless its creation finishes.

use tokio::task::JoinHandle;

use crate::engine::db_instance::db_instance::DbInstance;
use crate::engine::repo::{DurabilityPolicy, ReleaseProbe, RepoConfig, RepoInstance};
use crate::{DbError, DbResult};

use super::reclaimer::Release;

/// Dropping it before [`keep`](Self::keep) (a failed or cancelled creation)
/// removes what the creation wrote.
pub(in crate::shamir_db) struct RepoClaim {
    db: DbInstance,
    db_name: String,
    repo_name: String,
    release: Option<Release>,
    opening: Option<JoinHandle<DbResult<RepoInstance>>>,
    opened: Option<ReleaseProbe>,
}

impl RepoClaim {
    pub(super) fn new(db: DbInstance, db_name: &str, repo_name: &str, release: Release) -> Self {
        Self {
            db,
            db_name: db_name.to_string(),
            repo_name: repo_name.to_string(),
            release: Some(release),
            opening: None,
            opened: None,
        }
    }

    /// Open and register the repository. The open runs on its own task, so a
    /// cancelled caller cannot leave one still writing the directory unwatched.
    pub(in crate::shamir_db) async fn open(
        &mut self,
        config: RepoConfig,
        policy: DurabilityPolicy,
    ) -> DbResult<()> {
        let opening = self.opening.insert(tokio::spawn(Box::pin(
            RepoInstance::from_factory_with_durability(
                config.name,
                config.factory,
                config.tables,
                policy,
            ),
        )));
        let opened = opening.await;
        self.opening = None;
        let instance =
            opened.map_err(|error| DbError::Internal(format!("repository open: {error}")))??;
        self.opened = instance.release_probe();
        if let (Some(release), Some(probe)) = (self.release.as_mut(), self.opened.as_ref()) {
            release.wait_for(std::slice::from_ref(probe));
        }
        self.db.install_repo(instance);
        Ok(())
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
        let Some(release) = self.release.take() else {
            return;
        };
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let opening = self.opening.take();
        let opened = self.opened.take();
        let db = self.db.clone();
        let db_name = std::mem::take(&mut self.db_name);
        let repo_name = std::mem::take(&mut self.repo_name);
        runtime.spawn(async move {
            if let Some(opening) = opening {
                drop(opening.await);
            }
            if let Some(ours) = opened {
                // The row may have been saved before the caller gave up; only
                // an instance the catalogue does not name is unregistered.
                let saved = release
                    .reclaimer()
                    .system_store
                    .load_repository_record(&db_name, &repo_name)
                    .await;
                let still_ours = db
                    .get_repo(&repo_name)
                    .and_then(|repo| repo.release_probe())
                    .is_some_and(|live| live.ptr_eq(&ours));
                if matches!(saved, Ok(None)) && still_ours {
                    db.unregister_repo(&repo_name);
                }
            }
            drop(release);
        });
    }
}
