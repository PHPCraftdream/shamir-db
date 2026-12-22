//! The dictionaries a subscription delivers under. A replaced repository ends
//! the stream, with its reason, before an id of another dictionary leaves.

use std::hash::{BuildHasher, Hash, Hasher};
use std::sync::Arc;

use futures_util::stream::FuturesUnordered;
use futures_util::StreamExt;
use shamir_connect::common::push_envelope::PushKind;
use shamir_db::engine::repo::RepoWriteDomain;
use shamir_db::ShamirDb;
use shamir_query_types::batch::distinct_repos;
use shamir_query_types::read::ScopeTable;
use shamir_query_types::subscribe::deliver_mode::DeliverMode;
use shamir_query_types::subscribe::source::SubscriptionSource;
use shamir_query_types::subscription_wire::{
    encode_subscription_data, ReactiveError, SubscriptionData,
};
use shamir_query_types::wire::{WireFault, WireFaultCode};
use tokio::sync::watch;

use crate::subscriptions::flow::reactive::live_scope_fence;
use crate::subscriptions::push::encode_outer_frame;

struct Watched {
    domain: Arc<RepoWriteDomain>,
    replaced: watch::Receiver<()>,
    incarnation: Vec<u8>,
}

/// One entry per repository the deliveries read: the sources and the targets
/// of a reactive batch or call.
#[derive(Default)]
pub(crate) struct DictionaryWatch {
    repos: Vec<Watched>,
    /// A declared repository was already gone when the watch opened.
    gone: bool,
}

impl DictionaryWatch {
    /// Open before attaching the changefeed, so no replacement is missed. The
    /// client's declared incarnation wins over the live one.
    pub(crate) async fn open(
        db: &ShamirDb,
        db_name: &str,
        sources: &[SubscriptionSource],
        deliver: &DeliverMode,
        declared: &[ScopeTable],
    ) -> Self {
        let mut names: Vec<String> = sources.iter().map(|s| s.table.repo.clone()).collect();
        match deliver {
            DeliverMode::Batch(sub) => names.extend(distinct_repos(&sub.batch.queries)),
            DeliverMode::Call(call) => names.push(call.repo.clone()),
            DeliverMode::Records | DeliverMode::Keys => {}
        }
        names.sort();
        names.dedup();

        let mut repos = Vec::with_capacity(names.len());
        let mut gone = false;
        for name in names {
            let declared = declared.iter().find(|scope| scope.repo == name);
            let Some(instance) = db.get_db(db_name).and_then(|db| db.get_repo(&name)) else {
                gone |= declared.is_some();
                continue;
            };
            let domain = Arc::clone(instance.write_domain());
            let replaced = domain.replacement_watch();
            let incarnation = match declared {
                Some(scope) => scope.incarnation.clone(),
                None => match domain.current_dictionary_incarnation() {
                    Some(live) => live.to_vec(),
                    None => match live_scope_fence(db, db_name, &name).await {
                        Some(scope) => scope.incarnation,
                        None => continue,
                    },
                },
            };
            repos.push(Watched {
                domain,
                replaced,
                incarnation,
            });
        }
        Self { repos, gone }
    }

    /// Call after reading data and before pushing it. Memory only.
    pub(crate) fn is_replaced(&self) -> bool {
        self.gone
            || self.repos.iter().any(|watched| {
                watched.replaced.has_changed().unwrap_or(true)
                    || !watched
                        .domain
                        .current_dictionary_incarnation()
                        .is_some_and(|live| live.as_slice() == watched.incarnation.as_slice())
            })
    }

    /// cancel-safe: yes — observes only. Resolves when the registry drops,
    /// renames or replaces a watched repository.
    pub(crate) async fn wait_replaced(&self) {
        let mut signals: FuturesUnordered<_> = self
            .repos
            .iter()
            .map(|watched| {
                let mut replaced = watched.replaced.clone();
                async move {
                    let _ = replaced.changed().await;
                }
            })
            .collect();
        if signals.next().await.is_none() {
            std::future::pending::<()>().await;
        }
    }

    /// Keeps the shared decode caches apart for two instances of one name.
    pub(crate) fn discriminate(&self, base: u64) -> u64 {
        let mut hasher = shamir_collections::THasher::default().build_hasher();
        base.hash(&mut hasher);
        for watched in &self.repos {
            watched.incarnation.hash(&mut hasher);
        }
        hasher.finish()
    }

    /// The last event of a replaced stream: `Closed` itself carries no data.
    pub(crate) fn reason_frame(sub_id: u64, seq: u64) -> Option<Vec<u8>> {
        let data = encode_subscription_data(&SubscriptionData::ReactiveError(ReactiveError {
            error: WireFault::code(WireFaultCode::DictionaryMismatch),
        }))
        .ok()?;
        encode_outer_frame(PushKind::Event, sub_id, seq, Some(&data), None).ok()
    }
}
