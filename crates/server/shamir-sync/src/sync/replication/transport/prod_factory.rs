//! 386-c — production [`ReplSourceFactory`]: builds a [`WireReplSource`] for
//! each subscription by opening a real TLS+SCRAM [`shamir_client::Client`]
//! session to the subscription's `upstream` under a `replicator` account.
//!
//! # Credentials (386-c minimal)
//!
//! All outbound connections authenticate with a single shared `replicator`
//! account taken from the `[replication]` config section
//! ([`ReplicationConfig::replicator_user`] / `replicator_password`). This is
//! the minimal working path.
//!
//! TODO(386-c): a per-subscription credential store keyed by the
//! subscription's `upstream` — the current shape only supports one leader
//! identity for every subscription. `Subscription.upstream` is the only
//! endpoint hint available on the catalogue row today.
//!
//! # Connection is lazy and non-blocking (§5.6)
//!
//! The factory is a synchronous `Fn(&Subscription) -> Arc<dyn ReplSource>`,
//! but establishing a TLS+SCRAM session is async. We therefore return a
//! [`LazyWireSource`] that connects on first use, inside the follower loop's
//! own task — the factory itself never blocks the server, and a leader that
//! is momentarily unreachable at reconcile time does not stall boot (the
//! connect error surfaces as a transient [`ReplError::Transport`] the loop
//! retries with backoff).

#[cfg(test)]
#[path = "../tests/recovery_gap/pin_tests.rs"]
mod pin_tests;

#[cfg(test)]
#[path = "../tests/recovery_gap/codec_tests.rs"]
mod codec_tests;

use std::net::SocketAddr;
use std::sync::Arc;

use async_trait::async_trait;
use scc::hash_map::Entry;
use shamir_client::{Client, ConnectOptions};
use shamir_collections::THasher;
use shamir_query_types::wire::repl::ReplResponse;
use tokio::sync::Mutex;
use tracing::warn;
use zeroize::Zeroizing;

use super::replication_config::UpstreamPins;
use super::source::ReplSource;
use super::wire_source::WireReplSource;
use crate::replication::error::ReplError;
use crate::replication::supervisor::{ReplSourceFactory, Subscription};
use crate::sync::replication::transport::replicator_password::ReplicatorPassword;

/// Replicator credentials + TLS SNI resolved once from `[replication]` config
/// and shared (cheaply cloned) into every source the factory builds.
#[derive(Clone)]
struct ReplicatorCreds {
    user: String,
    password: ReplicatorPassword,
    server_name: String,
    pins: Arc<PinPolicy>,
}

/// Build a production [`ReplSourceFactory`] from the resolved replicator
/// credentials. Returns `None` when no `replicator_user` / `replicator_password`
/// is configured — with no credentials there is nothing to connect *as*, so
/// the supervisor is constructed without a factory (any `active` subscription
/// then logs and is skipped by reconcile until creds are configured).
pub fn build_prod_factory(
    user: Option<String>,
    password: Option<ReplicatorPassword>,
    server_name: String,
    upstream_pins: UpstreamPins,
) -> Option<ReplSourceFactory> {
    let (user, password) = match (user, password) {
        (Some(u), Some(p)) if !u.is_empty() && !p.reveal().is_empty() => (u, p),
        _ => return None,
    };
    let creds = ReplicatorCreds {
        user,
        password,
        server_name,
        pins: Arc::new(PinPolicy {
            configured: upstream_pins,
            learned: scc::HashMap::with_hasher(THasher::default()),
        }),
    };
    let factory: ReplSourceFactory = Arc::new(move |sub: &Subscription| {
        Arc::new(LazyWireSource::new(sub.upstream.clone(), creds.clone())) as Arc<dyn ReplSource>
    });
    Some(factory)
}

/// Shared across every source produced by one factory. Keys are operator-controlled
/// subscription upstreams; entries deliberately persist until process restart.
struct PinPolicy {
    configured: UpstreamPins,
    learned: scc::HashMap<SocketAddr, [u8; 32], THasher>,
}

/// Pure decision for configured and previously learned public pins.
fn check_pin(addr: SocketAddr, observed: [u8; 32], expected: &[[u8; 32]]) -> Result<(), ReplError> {
    if expected.contains(&observed) {
        return Ok(());
    }
    Err(ReplError::UpstreamKeyMismatch {
        upstream: addr,
        observed: hex::encode(observed),
        expected: expected
            .iter()
            .map(hex::encode)
            .collect::<Vec<_>>()
            .join(", "),
    })
}

impl PinPolicy {
    /// All handshake checks have succeeded and no replication data has been sent;
    /// this post-handshake comparison is equivalent to the in-handshake pin check.
    fn check(&self, addr: SocketAddr, observed: [u8; 32]) -> Result<(), ReplError> {
        if let Some(expected) = self.configured.0.get(&addr) {
            return check_pin(addr, observed, expected);
        }
        match self.learned.entry_sync(addr) {
            Entry::Occupied(entry) => check_pin(addr, observed, std::slice::from_ref(entry.get())),
            Entry::Vacant(entry) => {
                entry.insert_entry(observed);
                warn!(upstream = %addr, pin = %hex::encode(observed),
                    enrollment = %format!("\"{addr}\": [\"{}\"]", hex::encode(observed)),
                    "replication learned upstream key; verify out of band and enroll under replication.upstream_pins");
                Ok(())
            }
        }
    }
}

/// A [`ReplSource`] that connects to its upstream on first use and caches the
/// connected [`WireReplSource`] for subsequent calls.
///
/// One source (and one client connection) serves every pull target of its
/// subscription. Connection state lives behind a `tokio::sync::Mutex`
/// (sanctioned async guard — held only across the connect `.await`, so
/// targets contend on it only while the first connect is in flight). Once
/// connected, every op delegates to the inner [`WireReplSource`], which holds
/// no lock across a long poll, so the targets' polls overlap.
struct LazyWireSource {
    upstream: String,
    creds: ReplicatorCreds,
    inner: Mutex<Option<Arc<WireReplSource>>>,
}

impl LazyWireSource {
    fn new(upstream: String, creds: ReplicatorCreds) -> Self {
        Self {
            upstream,
            creds,
            inner: Mutex::new(None),
        }
    }

    fn dial_options(creds: &ReplicatorCreds, addr: SocketAddr) -> ConnectOptions {
        let opts = ConnectOptions {
            addr,
            server_name: creds.server_name.clone(),
            username: creds.user.clone(),
            password: Zeroizing::new(creds.password.reveal().as_bytes().to_vec()),
            // Pin policy is enforced after all handshake checks, before replication requests.
            accept_new_host: true,
            trusted_pin: None,
            // Production inter-node replication traffic: bound both the
            // connect attempt and each pull round-trip so an unresponsive or
            // partitioned upstream surfaces as a transient `ReplError` (the
            // supervisor loop then retries with backoff) instead of wedging
            // the replication worker forever on an unbounded await.
            connect_timeout: Some(std::time::Duration::from_secs(10)),
            handshake_timeout: None,
            request_timeout: Some(std::time::Duration::from_secs(35)),
        };
        opts
    }

    /// Return the connected inner source, establishing the session on first
    /// call. Connect failures are surfaced as transient
    /// [`ReplError::Transport`] so the loop retries with backoff.
    async fn connected(&self) -> Result<Arc<WireReplSource>, ReplError> {
        let mut guard = self.inner.lock().await;
        if let Some(src) = guard.as_ref() {
            return Ok(src.clone());
        }
        let addr = parse_upstream_addr(&self.upstream)
            .map_err(|e| ReplError::Transport(format!("upstream '{}': {e}", self.upstream)))?;
        let client = Client::connect(Self::dial_options(&self.creds, addr))
            .await
            .map_err(|e| {
                warn!(upstream = %self.upstream, error = %e, "supervisor: upstream connect failed");
                ReplError::Transport(e.to_string())
            })?;
        self.creds.pins.check(addr, client.server_pub_key_pin())?;
        let src = Arc::new(WireReplSource::new(client));
        *guard = Some(src.clone());
        Ok(src)
    }
}

#[async_trait]
impl ReplSource for LazyWireSource {
    async fn hello(&self, node_id: &str) -> Result<ReplResponse, ReplError> {
        self.connected().await?.hello(node_id).await
    }

    async fn pull(
        &self,
        db: &str,
        repo: &str,
        from_version: u64,
        limit: u32,
        wait_ms: Option<u32>,
    ) -> Result<ReplResponse, ReplError> {
        self.connected()
            .await?
            .pull(db, repo, from_version, limit, wait_ms)
            .await
    }

    async fn pull_seeded(
        &self,
        db: &str,
        repo: &str,
        from_version: u64,
        limit: u32,
        wait_ms: Option<u32>,
        seed_hold: Option<&str>,
    ) -> Result<ReplResponse, ReplError> {
        self.connected()
            .await?
            .pull_seeded(db, repo, from_version, limit, wait_ms, seed_hold)
            .await
    }
}

/// A [`ReplSource`] that can never connect — used as the boot-time stub when
/// no replicator credentials are configured (`replication = None`).
///
/// Every op returns a transient [`ReplError::Transport`]; the follower loop
/// treats it as a retryable failure and backs off. In practice reconcile only
/// starts loops for `active` subscriptions, so with an empty catalogue this
/// source is never driven — it exists so the supervisor can boot without
/// credentials.
pub struct NoopReplSource;

#[async_trait]
impl ReplSource for NoopReplSource {
    async fn hello(&self, _node_id: &str) -> Result<ReplResponse, ReplError> {
        Err(ReplError::Transport(
            "replication upstream unavailable: no replicator credentials configured".into(),
        ))
    }

    async fn pull(
        &self,
        _db: &str,
        _repo: &str,
        _from_version: u64,
        _limit: u32,
        _wait_ms: Option<u32>,
    ) -> Result<ReplResponse, ReplError> {
        Err(ReplError::Transport(
            "replication upstream unavailable: no replicator credentials configured".into(),
        ))
    }
}

/// Parse a subscription `upstream` string into a [`SocketAddr`].
///
/// Accepts a bare `host:port` or a `tcp://host:port` URL form. Only literal
/// socket addresses are resolved (no DNS) — matching the loopback e2e path;
/// hostname resolution is future work.
pub(super) fn parse_upstream_addr(upstream: &str) -> Result<SocketAddr, String> {
    let hostport = upstream
        .strip_prefix("tcp://")
        .or_else(|| upstream.strip_prefix("tls://"))
        .unwrap_or(upstream);
    hostport
        .parse::<SocketAddr>()
        .map_err(|e| format!("not a socket address: {e}"))
}
