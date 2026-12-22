//! What a follower says about itself on each pull of one run.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use shamir_db::access::Actor;
use shamir_db::engine::repo::{BoxRepoFactory, RepoConfig, RepoWriteReservation};
use shamir_db::engine::table::TableConfig;
use shamir_db::ShamirDb;
use shamir_query_types::wire::codec::wire_encode;
use shamir_query_types::wire::repl::ReplResponse;
use shamir_query_types::wire::replicated::ReplicatedEvent as WireReplicatedEvent;
use tokio_util::sync::CancellationToken;

use crate::replication::error::ReplError;
use crate::replication::follower_loop::{run_follower_loop, FollowerLoopConfig};
use crate::replication::source::{PullClaim, ReplSource};

/// Records the follower id of every pull. The first pull reserves the
/// follower repository, so a later read of its identity would be refused.
struct ClaimRecorder {
    follower: Arc<ShamirDb>,
    ids: Mutex<Vec<String>>,
    reservation: Mutex<Option<RepoWriteReservation>>,
}

#[async_trait]
impl ReplSource for ClaimRecorder {
    async fn hello(&self, _node_id: &str) -> Result<ReplResponse, ReplError> {
        Ok(ReplResponse::Hello {
            leader_epoch: 1,
            repos: Vec::new(),
        })
    }

    async fn pull(
        &self,
        _db: &str,
        _repo: &str,
        _from_version: u64,
        _limit: u32,
        _wait_ms: Option<u32>,
    ) -> Result<ReplResponse, ReplError> {
        Err(ReplError::Transport("the loop names itself".into()))
    }

    async fn pull_as(
        &self,
        _db: &str,
        _repo: &str,
        _from_version: u64,
        _limit: u32,
        _wait_ms: Option<u32>,
        claim: PullClaim<'_>,
    ) -> Result<ReplResponse, ReplError> {
        self.ids
            .lock()
            .expect("ids lock")
            .push(claim.follower_id.to_owned());
        let repo = self.follower.get_db("claims").unwrap().get_repo("main");
        let mut reservation = self.reservation.lock().expect("reservation lock");
        if reservation.is_none() {
            *reservation = repo.unwrap().write_domain().try_place_reservation();
        }
        Ok(ReplResponse::Pull {
            schema_digest: None,
            repo_lineage_id: Some([1; 16]),
            history_epoch: Some(0),
            gap_first: None,
            gap_through: None,
            leader_epoch: 1,
            events: wire_encode(&Vec::<WireReplicatedEvent>::new()).expect("empty event list"),
            gap_at: None,
            current_version: 0,
        })
    }
}

#[tokio::test]
async fn the_follower_id_is_read_once_per_run() {
    let db = ShamirDb::init_memory().await.expect("init db");
    db.create_db_as("claims", Actor::System)
        .await
        .expect("create db");
    let config =
        RepoConfig::new("main", BoxRepoFactory::in_memory()).add_table(TableConfig::new("items"));
    db.add_repo_as("claims", config, Actor::System)
        .await
        .expect("create repo");
    let db = Arc::new(db);
    let source = Arc::new(ClaimRecorder {
        follower: Arc::clone(&db),
        ids: Mutex::new(Vec::new()),
        reservation: Mutex::new(None),
    });

    run_follower_loop(
        db,
        Arc::clone(&source) as Arc<dyn ReplSource>,
        FollowerLoopConfig::new("node", "claims", "main")
            .with_identity_fence(false)
            .with_max_iterations(2),
        CancellationToken::new(),
    )
    .await
    .expect("two idle iterations");

    let ids = source.ids.lock().expect("ids lock");
    assert_eq!(ids.len(), 2);
    assert!(!ids[0].is_empty());
    assert_eq!(ids[1], ids[0]);
}
