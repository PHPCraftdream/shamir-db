//! Factory body-codec opt-in end-to-end (tasks #2028/#2029/#2073): a
//! numeric-opt-in production follower factory completes real Hello + Pull
//! rounds against a dual leader holding a NONEMPTY publication, applies the
//! rows, and converges to the same bookmark/rows as the default (Named)
//! follower of the same leader. The event blob the leader embeds is the
//! SAME bytes for both codecs (asserted via the raw `Client::repl` seam on
//! both codecs — no re-encode oracle). The wrong-pin policy is unchanged on
//! the numeric factory.
//!
//! Unix-only: the shared seed harness boots a real leader child process
//! (POSIX signals for the kill paths elsewhere in the crate).
#![cfg(unix)]

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use shamir_client::{BodyCodec, Client, ConnectOptions};
use shamir_db::ShamirDb;
use shamir_query_types::wire::repl::{ReplRequest, ReplResponse};
use shamir_server::replication::{
    build_prod_factory_with_codec, ReplError, ReplSource, ReplSourceFactory, ReplicatorPassword,
    Subscription, SubscriptionSupervisor,
};
use zeroize::Zeroizing;

use crate::seed_recovery_e2e::harness::{child, follower, ops, wire};

/// A heavily loaded leader child (a few CPU-starved servers share one CI
/// runner) can silently drop a TLS+SCRAM handshake — the harness itself
/// documents the transient and `child::connect` retries every login a
/// bounded number of times for exactly this reason. Every DIRECT dial in
/// this file gets the same bounded retry on the TRANSPORT class only
/// (dropped handshake / framing EOF); a typed non-transport outcome (a
/// successful reply, or e.g. `UpstreamKeyMismatch`) is terminal and is
/// never retried, so no assertion below is weakened.
const DIAL_ATTEMPTS: u32 = 5;
const DIAL_BACKOFF: Duration = Duration::from_millis(500);

/// Bounded retry for one factory-issued source op on `ReplError::Transport`.
async fn source_hello_with_retry(
    source: &dyn ReplSource,
    node_id: &str,
    codec: BodyCodec,
) -> ReplResponse {
    for attempt in 1..=DIAL_ATTEMPTS {
        match source.hello(node_id).await {
            Ok(reply) => return reply,
            Err(ReplError::Transport(error)) if attempt < DIAL_ATTEMPTS => {
                eprintln!("{codec:?} factory hello attempt {attempt} dropped by the leader child ({error}); retrying");
                tokio::time::sleep(DIAL_BACKOFF).await;
            }
            Err(error) => panic!("{codec:?} factory hello failed: {error:?}"),
        }
    }
    unreachable!("the last attempt returns or panics")
}

/// A production supervisor over `home` with an explicit factory (Named or
/// Numeric) — same knobs as the harness default supervisor.
fn supervisor(
    home: &Arc<ShamirDb>,
    factory: ReplSourceFactory,
    name: &str,
) -> SubscriptionSupervisor {
    SubscriptionSupervisor::new(home.clone(), factory, name)
        .with_poll_wait_ms(200)
        .with_max_iterations(400)
        .with_validate_replicated_payload(false)
}

fn factory(codec: BodyCodec, pins: shamir_server::config::UpstreamPins) -> ReplSourceFactory {
    build_prod_factory_with_codec(
        Some(child::REPLICATOR.to_string()),
        Some(ReplicatorPassword::from(child::REPLICATOR_PW.to_string())),
        "localhost".to_string(),
        pins,
        codec,
    )
    .expect("replicator credentials resolve")
}

/// A raw pull client with an explicit codec — the existing observation seam
/// for the codec at the request boundary: the leader sniffs the request
/// codec and answers in kind, while the embedded event blob stays the
/// leader's own named bytes.
async fn pull_client(addr: SocketAddr, codec: BodyCodec) -> Client {
    let opts = ConnectOptions {
        addr,
        server_name: "localhost".to_string(),
        username: child::REPLICATOR.to_string(),
        password: Zeroizing::new(child::REPLICATOR_PW.as_bytes().to_vec()),
        accept_new_host: true,
        trusted_pin: None,
        connect_timeout: Some(Duration::from_secs(15)),
        handshake_timeout: None,
        request_timeout: Some(Duration::from_secs(35)),
    };
    let mut last = None;
    for attempt in 1..=DIAL_ATTEMPTS {
        match Client::connect_with_body_codec(opts.clone().with_body_codec(codec)).await {
            Ok(client) => {
                client
                    .repl(ReplRequest::Hello {
                        proto_ver: 1,
                        node_id: "codec-e2e-probe".to_string(),
                        capabilities: None,
                    })
                    .await
                    .expect("pull client hello");
                return client;
            }
            Err(error) => {
                eprintln!(
                    "{codec:?} pull client connect attempt {attempt} failed: {error}; retrying"
                );
                last = Some(error);
                tokio::time::sleep(DIAL_BACKOFF).await;
            }
        }
    }
    panic!(
        "pull client connect failed after {DIAL_ATTEMPTS} attempts: {:?}",
        last.expect("at least one attempt")
    );
}

/// The event bytes of one full Pull from version 0 (the leader's embedded
/// changelog blob, opaque at the wire layer). The Pull itself is retried on
/// the transport class like every other direct dial.
async fn pull_event_bytes(addr: SocketAddr, codec: BodyCodec) -> Vec<u8> {
    let client = pull_client(addr, codec).await;
    let req = ReplRequest::Pull {
        db: wire::DB.to_string(),
        repo: wire::REPO.to_string(),
        from_version: 0,
        limit: 1000,
        wait_ms: Some(0),
        capabilities: None,
    };
    for attempt in 1..=DIAL_ATTEMPTS {
        match client.repl(req.clone()).await {
            Ok(ReplResponse::Pull { events, .. }) => return events,
            Ok(other) => panic!("expected Pull reply, got {other:?}"),
            Err(error) if attempt < DIAL_ATTEMPTS => {
                eprintln!("{codec:?} probe pull attempt {attempt} failed: {error}; retrying");
                tokio::time::sleep(DIAL_BACKOFF).await;
            }
            Err(error) => panic!("{codec:?} probe pull failed: {error:?}"),
        }
    }
    unreachable!("the last attempt returns or panics")
}

/// A subscription descriptor pointed at the leader.
fn subscription(upstream: &str) -> Subscription {
    Subscription {
        name: "sub".into(),
        upstream: upstream.to_string(),
        publication: wire::PUBLICATION.into(),
        profile: "seedprof".into(),
        state: "active".into(),
        binding_generation: 0,
        binding_destinations: vec![],
    }
}

/// Wait until the follower has applied the leader's rows: both tables
/// nonempty and the bookmark advanced past the writes.
async fn wait_converged(home: &Arc<ShamirDb>, addr: SocketAddr) {
    follower::wait_until(
        "numeric follower convergence",
        Duration::from_secs(60),
        home,
        addr,
        || {
            let home = home.clone();
            async move {
                follower::bookmark(&home).await > 0
                    && !follower::rows(&home, wire::TABLES[0]).await.is_empty()
                    && !follower::rows(&home, wire::TABLES[1]).await.is_empty()
            }
        },
    )
    .await;
}

/// The data fingerprint comparator (bookmark + sorted rows of both tables).
async fn fingerprint(home: &Arc<ShamirDb>) -> String {
    ops::data_fingerprint(home).await
}

/// Numeric factory follower converges on the SAME rows and bookmark as the
/// default (Named) follower of the same dual leader; opposite-codec
/// sources against the same leader, same pins, same credentials both
/// succeed (typed Hello round trips); the embedded event blob is the SAME
/// bytes for both codecs.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn numeric_factory_follower_converges_like_named() {
    let root = tempfile::tempdir().unwrap();
    let port_lease = child::free_addr();
    let addr = port_lease.addr;
    let mut leader = child::spawn_leader(&root.path().join("leader"), addr).await;
    let admin = child::connect_admin(&leader).await;
    wire::setup_leader(&admin).await;
    // NONEMPTY publication: real changelog events before any follower starts.
    wire::put(&admin, wire::TABLES[0], "k1", 1).await;
    wire::put(&admin, wire::TABLES[0], "k2", 2).await;
    wire::put(&admin, wire::TABLES[1], "a1", 3).await;

    // Opposite-codec factory-issued Hellos against the same dual leader.
    let upstream = format!("tcp://{addr}");
    for codec in [BodyCodec::Named, BodyCodec::Numeric] {
        let source = factory(codec, Default::default())(&subscription(&upstream));
        let reply = source_hello_with_retry(source.as_ref(), "codec-e2e", codec).await;
        match reply {
            ReplResponse::Hello { repos, .. } => assert!(
                repos
                    .iter()
                    .any(|r| r.db == wire::DB && r.repo == wire::REPO),
                "{codec:?} hello must advertise app/main: {repos:?}",
            ),
            other => panic!("{codec:?} hello returned {other:?}"),
        }
    }

    // Named (default) follower.
    let named_home = Arc::new(follower::fresh_in_memory().await);
    ops::create_subscription(&named_home, &upstream, false).await;
    let named = supervisor(
        &named_home,
        factory(BodyCodec::Named, Default::default()),
        "codec-e2e-named",
    );
    named.reconcile().await;
    wait_converged(&named_home, addr).await;

    // Numeric (opt-in) follower against the SAME leader.
    let numeric_home = Arc::new(follower::fresh_in_memory().await);
    ops::create_subscription(&numeric_home, &upstream, false).await;
    let numeric = supervisor(
        &numeric_home,
        factory(BodyCodec::Numeric, Default::default()),
        "codec-e2e-numeric",
    );
    numeric.reconcile().await;
    wait_converged(&numeric_home, addr).await;

    // Same bookmark, same applied rows.
    assert_eq!(
        follower::bookmark(&named_home).await,
        follower::bookmark(&numeric_home).await,
        "bookmarks diverged across codecs",
    );
    assert_eq!(
        fingerprint(&named_home).await,
        fingerprint(&numeric_home).await
    );

    // The event blob the leader embeds is codec-independent: the raw
    // `Client::repl` seam carries the leader's own bytes for both codecs.
    let named_events = pull_event_bytes(addr, BodyCodec::Named).await;
    let numeric_events = pull_event_bytes(addr, BodyCodec::Numeric).await;
    assert!(!named_events.is_empty(), "publication must be nonempty");
    assert_eq!(
        named_events, numeric_events,
        "event blob re-encoded across codecs"
    );

    named.stop_all().await;
    numeric.stop_all().await;
    drop(admin);
    child::kill(&mut leader).await;
}

/// Negative kept: a wrong configured pin still fails with
/// `UpstreamKeyMismatch` on the NUMERIC factory — the pin policy is
/// codec-independent.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn numeric_factory_wrong_pin_still_fails() {
    let root = tempfile::tempdir().unwrap();
    let port_lease = child::free_addr();
    let addr = port_lease.addr;
    let mut leader = child::spawn_leader(&root.path().join("leader"), addr).await;
    let admin = child::connect_admin(&leader).await;
    wire::setup_leader(&admin).await;
    let mut wrong = admin.server_pub_key_pin();
    wrong[0] ^= 1;
    let config = format!("{{\"{addr}\":[\"{}\"]}}", hex::encode(wrong));
    let pins: shamir_server::config::UpstreamPins = serde_json::from_str(&config).unwrap();
    let upstream = format!("tcp://{addr}");
    let source = factory(BodyCodec::Numeric, pins)(&subscription(&upstream));
    // Transport-class drops are retried (see `source_hello_with_retry`); the
    // typed refusal itself is terminal — the final outcome MUST be the
    // `UpstreamKeyMismatch` pin failure, never a success.
    let mut outcome = None;
    for attempt in 1..=DIAL_ATTEMPTS {
        match source.hello("pin-check").await {
            Err(ReplError::Transport(error)) if attempt < DIAL_ATTEMPTS => {
                eprintln!("numeric factory pin-check attempt {attempt} dropped by the leader child ({error}); retrying");
                tokio::time::sleep(DIAL_BACKOFF).await;
            }
            other => {
                outcome = Some(other);
                break;
            }
        }
    }
    assert!(
        matches!(
            outcome.as_ref().expect("pin-check produced an outcome"),
            Err(ReplError::UpstreamKeyMismatch { .. })
        ),
        "wrong pin must fail with UpstreamKeyMismatch: {outcome:?}",
    );
    drop(admin);
    child::kill(&mut leader).await;
}
