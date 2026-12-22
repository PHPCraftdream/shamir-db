//! The one-call path: build by name, register unknown names, send, name the
//! reply.

use shamir_collections::{TFxMap, TFxSet};
use shamir_query_builder::batch::Batch;
use shamir_query_types::batch::{BatchRequest, BatchResponse, TransactionAbortReason};
use shamir_query_types::read::ScopeTable;

use super::batch::{NamedBatch, NamedReply, ReplyNames};
use super::learn::{analyze, HISTORY_NAMES};
use super::scopes::{NameScopes, NamedBuildError};
use crate::error::ClientError;
use crate::interner_cache::naming::{pins_of, Absent, NamePlan};
use crate::Client;

impl Client {
    /// Send a batch written with field names and get its rows back keyed by
    /// names, in one call.
    ///
    /// `build` fills the batch; it takes the scope of each repository it names
    /// fields of from [`NameScopes::repo`]. The client learns the dictionaries,
    /// registers names nobody wrote yet (a read that may not register them
    /// matches nothing), lowers, sends and names the reply: field names for
    /// full rows, the declared alias or field name for projections, at every
    /// nesting depth; a `call` result is the single row of its alias. A row
    /// the server sends with a record id also carries it as `_id`.
    ///
    /// `build` runs once to collect the names and once to lower them, and both
    /// again after a `dictionary_mismatch` (nothing was executed), which is
    /// retried once. It must build the same batch every time.
    ///
    /// An error after the reply arrived (naming) means the batch did run.
    pub async fn execute_named<F, T>(
        &self,
        db: &str,
        build: F,
    ) -> Result<NamedReply<T>, ClientError>
    where
        F: Fn(&mut Batch, &NameScopes) -> Result<T, NamedBuildError>,
    {
        let mut retried = false;
        loop {
            let NamedBatch {
                request,
                mut names,
                handles,
            } = self.prepare_named(db, &build).await?;
            match self.execute_declared(db, request).await {
                Err(error) => {
                    let code = match &error {
                        ClientError::Db { code, .. } => code.as_str(),
                        _ => "",
                    };
                    let mismatch = code == "dictionary_mismatch";
                    if mismatch || code == "unknown_field_id" {
                        self.forget_reply_repos(&names);
                    }
                    if !mismatch || retried {
                        return Err(error);
                    }
                }
                Ok((response, grants, scopes)) => {
                    names.pinned = pins_of(&scopes);
                    let mismatch = response
                        .transaction
                        .as_ref()
                        .and_then(|tx| tx.abort_reason())
                        == Some(TransactionAbortReason::DictionaryMismatch);
                    if mismatch {
                        self.forget_reply_repos(&names);
                    }
                    if !mismatch || retried {
                        let response = self.name_reply(&names, response).await?;
                        return Ok(NamedReply {
                            response,
                            grants,
                            handles,
                            names,
                        });
                    }
                }
            }
            retried = true;
        }
    }

    /// Lower a batch written with field names without sending it: the first
    /// half of [`Self::execute_named`], for another send path.
    pub async fn prepare_named<F, T>(
        &self,
        db: &str,
        build: F,
    ) -> Result<NamedBatch<T>, ClientError>
    where
        F: Fn(&mut Batch, &NameScopes) -> Result<T, NamedBuildError>,
    {
        let (analysis, mut wanted) = {
            let scopes = NameScopes::collecting();
            let (_, request) = scopes.build(&build)?;
            (analyze(&request), scopes.collected())
        };
        // A repository this batch creates cannot own what is cached under its
        // name.
        for repo in &analysis.created {
            self.forget_dictionary(db, repo);
        }
        for repo in &analysis.row_repos {
            wanted.entry(repo.clone()).or_default();
        }
        for repo in &analysis.history {
            let names = wanted.entry(repo.clone()).or_default();
            for name in HISTORY_NAMES {
                if !names.iter().any(|known| known == name) {
                    names.push(name.to_owned());
                }
            }
        }

        let mut next_absent = u64::MAX;
        let mut repos = TFxMap::default();
        for (repo, names) in &wanted {
            if analysis.created.contains(repo) {
                if !names.is_empty() {
                    return Err(ClientError::Protocol(format!(
                        "repository {repo:?} is created by this batch, so its field names cannot be lowered yet: create it in an earlier batch"
                    )));
                }
                continue;
            }
            let names: Vec<&str> = names.iter().map(String::as_str).collect();
            match self
                .learn_repo(db, repo, &names, analysis.reads_only, &mut next_absent)
                .await
            {
                Ok(resolution) => {
                    repos.insert(repo.clone(), resolution);
                }
                // Nothing to lower here: the server gives its own verdict.
                Err(_) if names.is_empty() => {}
                Err(error) => return Err(error),
            }
        }

        let absent: Absent = repos
            .values()
            .flat_map(|repo| repo.absent.iter().map(|(name, id)| (*id, name.clone())))
            .collect();
        let tables: Vec<ScopeTable> = repos
            .iter()
            .filter_map(|(repo, resolution)| {
                resolution.incarnation.map(|incarnation| ScopeTable {
                    repo: repo.clone(),
                    incarnation: incarnation.to_vec(),
                })
            })
            .collect();

        let (handles, mut request, declared) = {
            let scopes = NameScopes::resolving(repos);
            let (handles, request) = scopes.build(&build)?;
            (handles, request, scopes.declared())
        };
        request
            .scopes
            .retain(|own| !tables.iter().any(|table| table.repo == own.repo));
        request.scopes.extend(tables);
        let names = self.reply_names(db, &request, NamePlan::of(&request, &declared)?, absent)?;
        Ok(NamedBatch {
            request,
            names,
            handles,
        })
    }

    /// Name the reply to [`NamedBatch::request`].
    pub async fn name_response<T>(
        &self,
        batch: &NamedBatch<T>,
        response: BatchResponse,
    ) -> Result<BatchResponse, ClientError> {
        self.name_reply(&batch.names, response).await
    }

    /// Send an already lowered batch and return its rows keyed by names.
    ///
    /// It registers nothing: the batch carries field ids already. To write by
    /// name use [`Self::execute_named`], which also keeps declared aliases
    /// (here a projected column gets its default label).
    pub async fn execute_with_touch(
        &self,
        db: &str,
        batch: BatchRequest,
    ) -> Result<BatchResponse, ClientError> {
        let plan = NamePlan::of(&batch, &[])?;
        let mut names = self.reply_names(db, &batch, plan, Absent::default())?;
        let (response, _, scopes) = self.execute_declared(db, batch).await?;
        names.pinned = pins_of(&scopes);
        self.name_reply(&names, response).await
    }

    /// Collect what naming needs and refuse clashing labels before the send.
    fn reply_names(
        &self,
        db: &str,
        request: &BatchRequest,
        plan: NamePlan,
        absent: Absent,
    ) -> Result<ReplyNames, ClientError> {
        let mut repos = TFxSet::default();
        plan.collect_repos(&mut repos);
        let names = ReplyNames {
            db: db.to_owned(),
            repos: repos.into_iter().collect(),
            scope_repos: request.scopes.iter().map(|t| t.repo.clone()).collect(),
            pinned: pins_of(&request.scopes),
            absent,
            plan,
        };
        self.naming(db, &names.repos, &names.scope_repos, &names.absent)
            .check_labels(&names.plan)?;
        Ok(names)
    }

    async fn name_reply(
        &self,
        names: &ReplyNames,
        mut response: BatchResponse,
    ) -> Result<BatchResponse, ClientError> {
        let results = self
            .name_with(
                &names.db,
                &names.repos,
                &names.scope_repos,
                &names.absent,
                &names.pinned,
                |naming| naming.results(&names.plan, &response.results),
            )
            .await?;
        response.results = results;
        Ok(response)
    }

    fn forget_reply_repos(&self, names: &ReplyNames) {
        for repo in names.repos.iter().chain(&names.scope_repos) {
            self.forget_dictionary(&names.db, repo);
        }
    }
}
