//! Fixture: real TokenService over a temp dir, a minted read-only token
//! verified through the RestGate, and a recording ScopedHandler executor,
//! mirroring the sibling gate tests' fixture shape.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use shamir_connect::server::audit_chain::{
    AuditAppender, AuditChain, AuditChainWriter, AuditEntry,
};
use shamir_connect::server::token::{OwnerFloors, TokenChannels, TokenMode, Verified};
use shamir_connect::server::TokenSessionStore;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::query::Query;
use shamir_query_types::filter::FilterValue;
use shamir_query_types::wire::codec::wire_decode;
use shamir_query_types::wire::preflight::{sniff_root, BodyCodec};
use shamir_query_types::wire::CURRENT_QUERY_LANG_VERSION;
use shamir_query_types::wire::{DbRequest, DbResponse};
use tempfile::TempDir;
use zeroize::Zeroizing;

use bytes::Bytes;
use shamir_transport_http::{
    AuthHeader, Endpoint as HttpEndpoint, ExecOutcome, ExecStatus, GateDecision, PeerInfo,
    RequestMetadata, RestExecutor, TokenGate,
};

use super::super::super::executor::{RestHandler, ScopedHandler};
use super::super::super::gate::{RestGate, RestGateRails};
use crate::config::TokensConfig;
use crate::security::tokens::{NewToken, TokenService, TokenServiceOptions};

/// Two-second watchdog bound for one execute call. A timeout cannot preempt
/// a CPU loop that never awaits; every loop in this suite is bounded.
pub(crate) const EXEC_BOUND: Duration = Duration::from_secs(2);

/// Fixed clock reading for the fixture.
pub(crate) const NOW: u64 = 20_000_000_000;

struct Owners {
    present: AtomicBool,
}
impl OwnerFloors for Owners {
    fn floor_if_present(&self, id: &[u8; 16]) -> Option<u64> {
        (*id == [7; 16] && self.present.load(Ordering::SeqCst)).then_some(0)
    }
}

struct Audit {
    entries: Mutex<Vec<AuditEntry>>,
}
impl AuditAppender for Audit {
    fn append_entry(&self, entry: &AuditEntry) -> Result<(), std::io::Error> {
        self.entries
            .lock()
            .expect("audit entries lock")
            .push(entry.clone());
        Ok(())
    }
    fn checkpoint(&self, _: u64, _: &[u8; 32]) -> Result<(), std::io::Error> {
        Ok(())
    }
}

/// Fixture service plus the verified-grant producer.
pub(crate) struct Fixture {
    service: Arc<TokenService>,
    gate: RestGate,
    _temp: TempDir,
}

/// Builds the fixture with a real token store on disk.
pub(crate) async fn fixture() -> Fixture {
    let temp = TempDir::new().expect("tempdir");
    let owners = Arc::new(Owners {
        present: AtomicBool::new(true),
    });
    let audit = Arc::new(Audit {
        entries: Mutex::new(Vec::new()),
    });
    let audit_writer = Arc::new(AuditChainWriter::new(AuditChain::new([2; 32]), audit));
    let service = Arc::new(
        TokenService::open(TokenServiceOptions {
            data_dir: temp.path().to_path_buf(),
            token_key: Zeroizing::new([3; 32]),
            owners: owners.clone(),
            sessions: Arc::new(TokenSessionStore::new()),
            audit: audit_writer,
            config: TokensConfig::default(),
            read_only_node: false,
            clock: Arc::new(|| Some(NOW)),
        })
        .await
        .expect("service"),
    );
    let gate = RestGate::new(
        Arc::clone(&service),
        Arc::new(|| Some(NOW)),
        RestGateRails {
            plaintext_remote: false,
            allow_plaintext_write: false,
        },
    );
    Fixture {
        service,
        gate,
        _temp: temp,
    }
}

/// Mints a fresh read-only REST-channel token (the crate's own producer).
pub(crate) async fn mint_rest_token(f: &Fixture, label: &str) -> String {
    f.service
        .create(NewToken {
            owner_user_id: [7; 16],
            owner_roles: vec![String::from("reader")],
            label: String::from(label),
            ttl_secs: Some(60),
            mode: TokenMode::ReadOnly,
            channels: TokenChannels::Rest,
            databases: None,
        })
        .await
        .expect("create token")
        .token
        .as_str()
        .to_owned()
}

/// Verifies a minted token through the real gate into a `Verified` grant.
pub(crate) async fn verified_grant(f: &Fixture, token: &str) -> Verified {
    let header = format!("Bearer {token}");
    match f
        .gate
        .authenticate(
            AuthHeader::Single(header.as_bytes()),
            HttpEndpoint::Rest,
            peer(),
        )
        .await
    {
        GateDecision::Allow(grant) => grant,
        other => {
            let allowed = matches!(other, GateDecision::Allow(_));
            assert!(allowed, "fixture token must verify through the real gate");
            unreachable!("Allow handled above")
        }
    }
}

/// Shuts the fixture gate down cleanly.
pub(crate) async fn shutdown_gate(f: &Fixture) {
    f.gate.shutdown().await;
}

fn peer() -> PeerInfo {
    PeerInfo {
        addr: SocketAddr::new(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1)), 7340),
        tls: false,
        forwarded_for: Vec::new(),
    }
}

/// Encodes a valid `DbRequest::Execute` with the crate's real builder
/// (the named request encoder this lane seeds from).
pub(crate) fn execute_request() -> Vec<u8> {
    let mut b = Batch::new();
    b.id("v");
    b.query("all", Query::from("items"));
    let req = DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: String::from("prod"),
        batch: b.build(),
    };
    rmp_serde::to_vec_named(&req).expect("encode valid request")
}

/// What the recording handler observed and what the executor returned.
pub(crate) struct ExecuteOutcome {
    /// Executor status.
    pub(crate) status: ExecStatus,
    /// Decoded body when it parses as a DbResponse.
    pub(crate) response: Option<DbResponse>,
}

/// Recording executor: the native call counter plus every decoded request
/// the native handler observed (so accepted mutations can be compared
/// canonically against the seed).
pub(crate) struct RecordingExecutor {
    /// The executor under test.
    pub(crate) handler: RestHandler,
    /// Native handler invocation count.
    pub(crate) calls: Arc<AtomicU64>,
    /// Requests the native handler received, in order.
    pub(crate) requests: Arc<Mutex<Vec<DbRequest>>>,
}

impl RecordingExecutor {
    /// Native handler invocation count so far.
    pub(crate) fn calls(&self) -> u64 {
        self.calls.load(Ordering::SeqCst)
    }

    /// Canonical `rmp_serde` re-encoding of the most recently observed
    /// request.
    pub(crate) fn last_request_canonical(&self) -> Vec<u8> {
        let requests = self.requests.lock().expect("requests lock");
        let last = requests.last().expect("native handler recorded a request");
        rmp_serde::to_vec_named(last).expect("re-encode observed request canonically")
    }
}

/// The native handler shape `ScopedHandler::with_handler` accepts.
type NativeHandlerFn = Arc<
    dyn for<'a> Fn(
            &'a shamir_connect::server::session::Session,
            DbRequest,
            &'a shamir_connect::server::conn_services::ConnectionServices,
            BodyCodec,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = Result<Vec<u8>, String>> + Send + 'a>,
        > + Send
        + Sync,
>;

/// Builds a `RestHandler` whose native handler records executions and the
/// decoded request bytes it observed.
pub(crate) fn recording_executor(f: &Fixture) -> RecordingExecutor {
    let calls = Arc::new(AtomicU64::new(0));
    let calls_in_handler = Arc::clone(&calls);
    let requests = Arc::new(Mutex::new(Vec::new()));
    let requests_in_handler = Arc::clone(&requests);
    let handler: NativeHandlerFn = Arc::new(move |_session, request, _conn, _codec| {
        calls_in_handler.fetch_add(1, Ordering::SeqCst);
        requests_in_handler
            .lock()
            .expect("requests lock")
            .push(request);
        Box::pin(async move { Ok(Vec::new()) })
    });
    let executor = RestHandler::with_scoped_handler(
        Arc::clone(&f.service),
        ScopedHandler::with_handler(handler),
        Arc::new(|| Some(NOW)),
        Arc::new(|_: &[u8; 16]| String::from("entry-fuzz")),
    );
    RecordingExecutor {
        handler: executor,
        calls,
        requests,
    }
}

/// `ExecStatus` has no `PartialEq`; compares variants by discriminant.
pub(crate) fn same_status(a: ExecStatus, b: ExecStatus) -> bool {
    std::mem::discriminant(&a) == std::mem::discriminant(&b)
}

/// Runs one execute under a caller-chosen watchdog bound and decodes the
/// outcome; a watchdog expiry is a typed test failure naming the case and
/// input. The timeout MUST be awaited inside a runtime context (`tokio::time::timeout`
/// built outside `block_on` panics); callers running on a dedicated thread
/// build that context with a current-thread runtime inside the worker.
pub(crate) async fn execute_bounded(
    executor: &RestHandler,
    grant: &Verified,
    case: &str,
    body: Vec<u8>,
    bound: Duration,
) -> ExecuteOutcome {
    let outcome: ExecOutcome = match tokio::time::timeout(
        bound,
        executor.execute_with_metadata(
            grant,
            Bytes::from(body.clone()),
            RequestMetadata::default(),
        ),
    )
    .await
    {
        Ok(outcome) => outcome,
        Err(_) => panic!(
            "case {case}: execute exceeded {bound:?} (watchdog only fires at await points); hex {}",
            hex_head(&body)
        ),
        };
    // A refusal is encoded in the codec its body classified as: numeric
    // bodies answer numeric, everything else (named, unclassifiable) named.
    let response = match sniff_root(&outcome.body) {
        Ok(BodyCodec::Numeric) => wire_decode::<DbResponse>(&outcome.body).ok(),
        _ => rmp_serde::from_slice::<DbResponse>(&outcome.body).ok(),
    };
    ExecuteOutcome {
        status: outcome.status,
        response,
    }
}

/// Runs one execute under the two-second watchdog and decodes the outcome;
/// a watchdog expiry is a typed test failure naming the case and input.
pub(crate) async fn execute(
    executor: &RestHandler,
    grant: &Verified,
    case: &str,
    body: Vec<u8>,
) -> ExecuteOutcome {
    execute_bounded(executor, grant, case, body, EXEC_BOUND).await
}

/// Deep request bytes WITHOUT building a deep Rust value: a real
/// producer-encoded depth-1 request is spliced with raw repeated
/// fixarray(1) markers around the producer's own null leaf, so no
/// recursive `FilterValue` is constructed, cloned, serialized or
/// dropped beyond depth 1 and the bytes grow iteratively.
pub(crate) fn spliced_nested_execute_request(depth: usize) -> Vec<u8> {
    let shallow = nested_execute_request(1);
    let needle = [0x91_u8, 0xc0_u8]; // fixarray(1) + Null leaf
    let hits: Vec<usize> = shallow
        .windows(2)
        .enumerate()
        .filter(|(_, w)| *w == needle)
        .map(|(at, _)| at)
        .collect();
    assert_eq!(
        hits.len(),
        1,
        "depth-1 producer request must contain exactly one array+null filter value"
    );
    let at = hits[0];
    let mut out = Vec::with_capacity(shallow.len() - 2 + depth + 1);
    out.extend_from_slice(&shallow[..at]);
    out.extend(std::iter::repeat_n(0x91_u8, depth));
    out.push(0xc0_u8);
    out.extend_from_slice(&shallow[at + 2..]);
    out
}

/// Hex-encodes at most the first 128 bytes for failure messages.
pub(crate) fn hex_head(input: &[u8]) -> String {
    let end = input.len().min(128);
    let mut out = String::new();
    for byte in &input[..end] {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

// Offset helpers for map-header rewriting. There is NO hand-written
// general MessagePack reader or recursive value-skipping walker here: the
// offsets are derived ONLY from the typed producer encoder
// (`rmp_serde::to_vec_named`), via the fixstr key bytes it deterministically
// emits, and every entry is gated by a control that runs the crate's REAL
// reader API (`rmp_serde::from_slice::<DbRequest>`) over the buffer first.
// No byte produced outside the producer is ever rewritten.

/// Control: the bytes must be a genuine producer encoding — the crate's
/// real MessagePack reader (`rmp_serde::from_slice`) must decode them. These
/// helpers are never pointed at hand-typed or hostile bytes.
fn assert_producer_bytes(bytes: &[u8]) -> bool {
    rmp_serde::from_slice::<DbRequest>(bytes).is_ok()
}

/// Encodes `key` exactly as the real named encoder emits map keys: a fixstr
/// marker plus the UTF-8 bytes (all producer keys here are short ASCII, so
/// the fixstr form always applies).
fn producer_key_bytes(key: &str) -> Vec<u8> {
    let len = key.len();
    assert!(len < 32, "producer key must encode as a fixstr");
    let mut out = Vec::with_capacity(1 + len);
    out.push(0xa0 | len as u8);
    out.extend_from_slice(key.as_bytes());
    out
}

/// First offset where `needle` occurs in `bytes`, if any.
fn find_sub(bytes: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || bytes.len() < needle.len() {
        return None;
    }
    bytes
        .windows(needle.len())
        .position(|window| window == needle)
}

/// Parses the map header at `at`: returns its encoded byte length and
/// declared entry count (marker-only parse; no value walking).
fn map_header_at(bytes: &[u8], at: usize) -> Option<(usize, usize)> {
    let (header_len, count) = match *bytes.get(at)? {
        marker @ 0x80..=0x8f => (1usize, usize::from(marker & 0x0f)),
        0xde => (
            3usize,
            usize::from(u16::from_be_bytes([
                *bytes.get(at + 1)?,
                *bytes.get(at + 2)?,
            ])),
        ),
        0xdf => (
            5usize,
            usize::try_from(u32::from_be_bytes([
                *bytes.get(at + 1)?,
                *bytes.get(at + 2)?,
                *bytes.get(at + 3)?,
                *bytes.get(at + 4)?,
            ]))
            .ok()?,
        ),
        _ => return None,
    };
    Some((header_len, count))
}

/// Parses the map header that follows the byte offset `key_end` (the
/// header of the value of the key that ends there). Returns `(header byte
/// offset, header byte length, declared entry count)`.
fn map_header_after(bytes: &[u8], key_end: usize) -> Option<(usize, usize, usize)> {
    let (header_len, count) = map_header_at(bytes, key_end)?;
    Some((key_end, header_len, count))
}

/// Locates the MessagePack map header reached by following `path` of named
/// producer keys from the top-level map. Returns `(header byte offset,
/// header byte length, declared entry count)`.
///
/// Implementation is offset-derivation from the typed encoder only: the
/// named encoder emits each map key as a fixstr and the target map's
/// header sits immediately after the last key of `path`. There is no
/// recursive value skipping. Callers assert in a control that the located
/// header holds the producer's real entry count before any rewrite.
pub(crate) fn locate_map_header(bytes: &[u8], path: &[&str]) -> Option<(usize, usize, usize)> {
    assert!(
        assert_producer_bytes(bytes),
        "control: locate_map_header only accepts genuine rmp_serde producer bytes"
    );
    if path.is_empty() {
        let (header_len, count) = map_header_at(bytes, 0)?;
        return Some((0, header_len, count));
    }
    let mut search_from = 0usize;
    let mut last_key_end = 0usize;
    for key in path {
        let needle = producer_key_bytes(key);
        let at = find_sub(&bytes[search_from..], &needle)? + search_from;
        last_key_end = at + needle.len();
        search_from = last_key_end;
    }
    map_header_after(bytes, last_key_end)
}

/// Rewrites the map header at `path` to declare `new_len` entries, using
/// the marker the producer itself would emit for that count (map16/map32)
/// and leaving every payload byte untouched.
pub(crate) fn inflate_declared_map_count(bytes: &[u8], path: &[&str], new_len: usize) -> Vec<u8> {
    let (offset, header_len, _) = locate_map_header(bytes, path).expect("map header located");
    let mut header = if new_len <= usize::from(u16::MAX) {
        let mut map16 = vec![0xde_u8];
        let encoded = u16::try_from(new_len).expect("declared count fits u16");
        map16.extend_from_slice(&encoded.to_be_bytes());
        map16
    } else {
        let mut map32 = vec![0xdf_u8];
        let encoded = u32::try_from(new_len).expect("declared count fits u32");
        map32.extend_from_slice(&encoded.to_be_bytes());
        map32
    };
    let mut out = Vec::with_capacity(bytes.len() - header_len + header.len());
    out.extend_from_slice(&bytes[..offset]);
    out.append(&mut header);
    out.extend_from_slice(&bytes[offset + header_len..]);
    out
}

/// Builds a producer-encoded `DbRequest::Execute` whose single read query
/// carries a filter value nested `depth` levels deep: `FilterValue::Array`
/// repeated `depth` times around one leaf — one marker byte per level with
/// a single leaf, not repeated empty values.
pub(crate) fn nested_execute_request(depth: usize) -> Vec<u8> {
    let mut value = FilterValue::Null;
    for _ in 0..depth {
        value = FilterValue::Array(vec![value]);
    }
    let mut b = Batch::new();
    b.id("v");
    b.query("all", Query::from("items").where_eq("f", value));
    let req = DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: String::from("prod"),
        batch: b.build(),
    };
    rmp_serde::to_vec_named(&req).expect("encode nested request")
}
