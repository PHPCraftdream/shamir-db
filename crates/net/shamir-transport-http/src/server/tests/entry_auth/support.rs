//! Recording gate/executor and the full-stack harness for the
//! Authorization entrance: the real production listener entry — the public
//! `crate::server::accept::serve` (`src/server/accept.rs:55-82`, which
//! delegates to `serve_inner`) — over a loopback `TcpListener`, with the
//! real Hyper HTTP/1 parser behind the real `GuardedIo` scanner.

use crate::budget::BodyBudget;
use crate::config::{EndpointSet, GateDenialResponse, HttpLimits, HttpServerConfig};
use crate::gate::{
    AuthHeader, ConnAdmission, ExecOutcome, ExecStatus, GateDecision, PeerInfo, RestExecutor,
    TokenGate,
};
use crate::server::accept::{serve, ServeError};
use crate::server::service::unauthorized_body;

use bytes::Bytes;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Notify;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

/// Two-second watchdog. A timeout cannot preempt a CPU loop that never
/// awaits; every loop in this suite is bounded by construction.
pub(crate) const PHASE_TIMEOUT: Duration = Duration::from_secs(2);

/// Request writes are split into fragments of this size with yields between
/// them, so the real socket writer delivers the head in partial writes.
const FRAGMENT_BYTES: usize = 64;

/// How long a leg may wait for the production listener to release its
/// admission permits after a connection has fully ended.
const PERMIT_RELEASE_TIMEOUT: Duration = Duration::from_secs(2);

/// What the gate observed for the Authorization header cardinality and
/// bytes.
pub(crate) struct AuthSeen {
    /// True when two or more Authorization headers arrived.
    pub(crate) multiple: bool,
    /// Exact bytes of the single value, when exactly one arrived.
    pub(crate) value: Option<Vec<u8>>,
}

/// Gate that records what it saw and allows only single values, so a
/// Multiple cardinality is a typed refusal and never reaches the executor.
pub(crate) struct RecordingGate {
    seen: Mutex<Option<AuthSeen>>,
}

impl RecordingGate {
    /// Takes the recorded observation, if the gate ran.
    pub(crate) fn take_seen(&self) -> Option<AuthSeen> {
        self.seen.lock().expect("seen lock").take()
    }
}

impl TokenGate for RecordingGate {
    type Grant = ();

    async fn authenticate(
        &self,
        auth: AuthHeader<'_>,
        _endpoint: crate::config::Endpoint,
        _peer: PeerInfo,
    ) -> GateDecision<Self::Grant> {
        let seen = match auth {
            AuthHeader::Missing => AuthSeen {
                multiple: false,
                value: None,
            },
            AuthHeader::Single(value) => AuthSeen {
                multiple: false,
                value: Some(value.to_vec()),
            },
            AuthHeader::Multiple => AuthSeen {
                multiple: true,
                value: None,
            },
        };
        *self.seen.lock().expect("seen lock") = Some(seen);
        match auth {
            AuthHeader::Single(_) => GateDecision::Allow(()),
            AuthHeader::Missing | AuthHeader::Multiple => GateDecision::Unauthorized,
        }
    }

    fn still_valid(&self, _grant: &Self::Grant) -> bool {
        true
    }
}

/// Executor that counts every invocation, so "never reached" is observable.
struct CountingExecutor {
    calls: std::sync::atomic::AtomicUsize,
}

impl RestExecutor<()> for CountingExecutor {
    fn execute<'a>(
        &'a self,
        grant: &'a (),
        body: Bytes,
    ) -> impl std::future::Future<Output = ExecOutcome> + Send + 'a {
        self.execute_body(grant, body)
    }

    fn execute_with_metadata<'a>(
        &'a self,
        grant: &'a (),
        body: Bytes,
        _: crate::gate::RequestMetadata,
    ) -> impl std::future::Future<Output = ExecOutcome> + Send + 'a {
        self.execute_body(grant, body)
    }
}

impl CountingExecutor {
    fn execute_body(
        &self,
        _grant: &(),
        body: Bytes,
    ) -> impl std::future::Future<Output = ExecOutcome> + Send + '_ {
        self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        async move {
            ExecOutcome {
                status: ExecStatus::Ok,
                body,
                retry_after_secs: None,
                hold: None,
            }
        }
    }
}

/// Result of driving one request through the full pre-auth stack.
pub(crate) struct StackOutcome {
    /// HTTP status code of the response line, when one arrived.
    pub(crate) status: Option<u16>,
    /// How many times the executor ran for this drive.
    pub(crate) execute_calls: usize,
    /// What the gate saw, when it was reached.
    pub(crate) seen: Option<AuthSeen>,
    /// Harness-level timeout phase; always a test failure, never a refusal.
    pub(crate) harness_timeout: Option<String>,
    /// Client-side write/half-close failure detail, when any. A writer
    /// error alone is NEVER treated as an HTTP refusal; it is only a
    /// finding when no typed response was observed.
    pub(crate) write_failure: Option<String>,
    /// Client-side read failure detail, when the read-to-end errored.
    pub(crate) read_failure: Option<String>,
}

impl StackOutcome {
    /// Fails the case when the harness itself timed out.
    pub(crate) fn ensure_live(&self, case: &str, input: &[u8]) {
        if self.harness_timeout.is_some() {
            panic!(
                "{}",
                case_failure(
                    case,
                    None,
                    input,
                    "harness timeout (the 2s watchdog only fires at await points; it \
                     cannot preempt CPU-only loops that never await)"
                )
            );
        }
        // Structured IO classification: a socket write/read failure is a
        // finding only when the exchange produced no observed typed HTTP
        // response — a writer error beside an observed response is the
        // server winning a race to close, not a refusal inference.
        if (self.write_failure.is_some() || self.read_failure.is_some()) && self.status.is_none() {
            panic!(
                "{}",
                case_failure(
                    case,
                    None,
                    input,
                    &format!(
                        "client socket IO failed with no observed typed HTTP response \
                         (write: {:?}, read: {:?})",
                        self.write_failure, self.read_failure
                    )
                )
            );
        }
    }
}

/// Target used by every fixture request: a real known REST route so an
/// accepted single Authorization header genuinely reaches the executor
/// (`service.rs` `known` map: `/shamir/v1/request` requires POST with an
/// `application/msgpack` content type, which `RequestModel::fixed` emits).
pub(crate) const TARGET: &str = "/shamir/v1/request";

/// Builds the wire bytes for a POST of the canonical msgpack producer body
/// with one raw `Authorization` value, possibly containing bytes that are
/// illegal in a header value. The value region is located through the
/// fixture encoder (a sentinel of the same length is encoded, then
/// replaced), never by a hand-computed offset.
pub(crate) fn authorization_request(raw_value: &[u8]) -> Vec<u8> {
    let mut model = RequestModel::fixed("POST", TARGET, &unauthorized_body());
    let sentinel = "A".repeat(raw_value.len());
    model
        .headers
        .push((String::from("Authorization"), sentinel.clone()));
    // Production keeps connections alive (accept.rs:321); the close header
    // makes this single-request leg end so the response can be read to EOF.
    model
        .headers
        .push((String::from("Connection"), String::from("close")));
    let mut wire = model.encode();
    let needle = format!("Authorization: {sentinel}\r\n");
    let start = wire
        .windows(needle.len())
        .position(|window| window == needle.as_bytes())
        .expect("fixture encoder must emit the sentinel header");
    let at = start + "Authorization: ".len();
    wire.splice(at..at + sentinel.len(), raw_value.iter().copied());
    wire
}

/// Builds the wire bytes for a POST with two Authorization headers, both
/// carrying their raw bytes. Both value regions are located through the
/// fixture encoder with per-header sentinels of distinct lengths, so no
/// raw header line is hand-spliced.
pub(crate) fn two_authorization_request(first: &[u8], second: &[u8]) -> Vec<u8> {
    let mut model = RequestModel::fixed("POST", TARGET, &unauthorized_body());
    let sentinel_first = "A".repeat(2 * first.len() + 1);
    let sentinel_second = "B".repeat(2 * second.len() + 1);
    model
        .headers
        .push((String::from("Authorization"), sentinel_first.clone()));
    model
        .headers
        .push((String::from("Authorization"), sentinel_second.clone()));
    // Single-request leg over the production keep-alive listener.
    model
        .headers
        .push((String::from("Connection"), String::from("close")));
    let mut wire = model.encode();
    for (sentinel, raw) in [(sentinel_first, first), (sentinel_second, second)] {
        let needle = format!("Authorization: {sentinel}\r\n");
        let start = wire
            .windows(needle.len())
            .position(|window| window == needle.as_bytes())
            .expect("fixture encoder must emit each sentinel header");
        let at = start + "Authorization: ".len();
        wire.splice(at..at + sentinel.len(), raw.iter().copied());
    }
    wire
}

/// Builds the wire bytes for a POST without any Authorization header.
pub(crate) fn request_without_authorization() -> Vec<u8> {
    let mut model = RequestModel::fixed("POST", TARGET, &unauthorized_body());
    model
        .headers
        .push((String::from("Connection"), String::from("close")));
    model.encode()
}

/// Connection-admission permit whose drop is observable, so a test can
/// prove the production accept loop releases a permit after a connection
/// ends (`src/server/accept.rs:247-250,258-259`: `admission.admit` hands the
/// permit to the spawned connection task, which owns it until it returns).
struct ObservedPermit {
    live: Arc<AtomicUsize>,
    /// Signalled exactly once when the permit is dropped, so the waiter
    /// wakes on the release event instead of sleep-polling the counter.
    released: Arc<Notify>,
}

impl Drop for ObservedPermit {
    fn drop(&mut self) {
        self.live.fetch_sub(1, Ordering::SeqCst);
        self.released.notify_waiters();
    }
}

/// Counting admission: records every granted permit and how many are still
/// held by live connection tasks.
pub(crate) struct CountingAdmission {
    admitted: AtomicUsize,
    live: Arc<AtomicUsize>,
    /// Notified every time a permit is dropped.
    released: Arc<Notify>,
}

impl CountingAdmission {
    /// Connections admitted so far.
    pub(crate) fn admitted(&self) -> usize {
        self.admitted.load(Ordering::SeqCst)
    }

    /// Permits still held by live connection tasks.
    pub(crate) fn live(&self) -> usize {
        self.live.load(Ordering::SeqCst)
    }

    /// The release notification source: every permit drop signals it.
    pub(crate) fn released(&self) -> &Notify {
        &self.released
    }
}

impl ConnAdmission for CountingAdmission {
    fn admit(&self, _peer: &SocketAddr) -> Option<Box<dyn Send + Sync>> {
        self.admitted.fetch_add(1, Ordering::SeqCst);
        self.live.fetch_add(1, Ordering::SeqCst);
        Some(Box::new(ObservedPermit {
            live: Arc::clone(&self.live),
            released: Arc::clone(&self.released),
        }))
    }
}

/// Builds the config with the real config producer `HttpLimits`.
fn config() -> Arc<HttpServerConfig> {
    let budget = Arc::new(BodyBudget::new(64 * 1024));
    Arc::new(HttpServerConfig {
        limits: HttpLimits::new(64 * 1024, budget),
        endpoints: EndpointSet {
            rest: true,
            ws: false,
        },
        tls: None,
        hsts: false,
        forbidden_body: Arc::new(|_, _| GateDenialResponse {
            status: http::StatusCode::FORBIDDEN,
            body: Bytes::new(),
        }),
        ping_body: Bytes::new(),
    })
}

/// Reusable production listener instance: ONE real `serve` task over ONE
/// loopback `TcpListener` with ONE shared gate/executor/admission, so a
/// refusal and its valid control provably run on the SAME server.
pub(crate) struct Harness {
    gate: Arc<RecordingGate>,
    executor: Arc<CountingExecutor>,
    admission: Arc<CountingAdmission>,
    address: SocketAddr,
    shutdown: CancellationToken,
    task: JoinHandle<Result<(), ServeError>>,
}

/// Starts the production listener entry `serve` (`accept.rs:55`) on a
/// loopback port and returns the shared harness.
pub(crate) async fn start() -> Harness {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback listener");
    let address = listener.local_addr().expect("listener address");
    let gate = Arc::new(RecordingGate {
        seen: Mutex::new(None),
    });
    let executor = Arc::new(CountingExecutor {
        calls: AtomicUsize::new(0),
    });
    let admission = Arc::new(CountingAdmission {
        admitted: AtomicUsize::new(0),
        live: Arc::new(AtomicUsize::new(0)),
        released: Arc::new(Notify::new()),
    });
    let shutdown = CancellationToken::new();
    let task = tokio::spawn(serve(
        listener,
        config(),
        Arc::clone(&gate),
        Arc::clone(&executor),
        Arc::clone(&admission),
        shutdown.clone(),
    ));
    Harness {
        gate,
        executor,
        admission,
        address,
        shutdown,
        task,
    }
}

impl Harness {
    /// The shared counting admission (permit state observations).
    pub(crate) fn admission(&self) -> &CountingAdmission {
        &self.admission
    }

    /// Executor invocation count so far.
    pub(crate) fn execute_calls(&self) -> usize {
        self.executor.calls.load(Ordering::SeqCst)
    }

    /// Drives `input` through the real production listener entry: a fresh
    /// loopback TCP connection into `serve`'s accept loop, which runs the
    /// real `GuardedIo` scanner, the real Hyper HTTP/1 parser and
    /// `service::handle` (`accept.rs:55-82` → `serve_inner`). The request is
    /// written in `FRAGMENT_BYTES` fragments through the real socket writer,
    /// so the parser observes fragmented/partial delivery.
    pub(crate) async fn drive(&self, input: &[u8]) -> StackOutcome {
        let calls_before = self.execute_calls();
        let connect = tokio::time::timeout(PHASE_TIMEOUT, TcpStream::connect(self.address));
        let mut client = match connect.await {
            Ok(Ok(stream)) => stream,
            _ => {
                return StackOutcome {
                    status: None,
                    execute_calls: 0,
                    seen: None,
                    harness_timeout: Some(String::from("tcp_connect")),
                    write_failure: None,
                    read_failure: None,
                };
            }
        };
        /// What the client side of the exchange produced, with every IO phase
        /// classified instead of discarded.
        struct Exchange {
            /// Bytes read before EOF or error.
            response: Vec<u8>,
            /// Write or half-close failure detail, when either failed; `None`
            /// means the full request reached the socket writer cleanly.
            write_failure: Option<String>,
            /// Read failure detail, when the read-to-end errored; `None` means
            /// a clean EOF was observed.
            read_failure: Option<String>,
        }

        let exchange = async {
            let mut write_failure = None;
            for (index, chunk) in input.chunks(FRAGMENT_BYTES).enumerate() {
                if let Err(error) = client.write_all(chunk).await {
                    write_failure = Some(format!(
                        "partial write failure: fragment {} (byte offset {}) errored: {error}",
                        index,
                        index * FRAGMENT_BYTES
                    ));
                    break;
                }
                // Yield so the listener task can drain partial writes.
                tokio::task::yield_now().await;
            }
            if write_failure.is_none() {
                if let Err(error) = client.shutdown().await {
                    write_failure = Some(format!("half-close failed: {error}"));
                }
            }
            let mut response = Vec::new();
            let read_failure = match client.read_to_end(&mut response).await {
                Ok(_) => None,
                Err(error) => Some(format!(
                    "read-to-end failed after {} bytes: {error}",
                    response.len()
                )),
            };
            Exchange {
                response,
                write_failure,
                read_failure,
            }
        };
        let exchange = match tokio::time::timeout(PHASE_TIMEOUT, exchange).await {
            Ok(exchange) => exchange,
            Err(_) => {
                return StackOutcome {
                    status: None,
                    execute_calls: 0,
                    seen: None,
                    harness_timeout: Some(String::from("request_exchange")),
                    write_failure: None,
                    read_failure: None,
                };
            }
        };
        let Exchange {
            response,
            write_failure,
            read_failure,
        } = exchange;
        let seen = self.gate.take_seen();
        let status = String::from_utf8_lossy(&response)
            .lines()
            .next()
            .and_then(|line| line.split(' ').nth(1))
            .and_then(|code| code.parse::<u16>().ok());
        StackOutcome {
            status,
            execute_calls: self.execute_calls() - calls_before,
            seen,
            harness_timeout: None,
            write_failure,
            read_failure,
        }
    }

    /// Waits, bounded, until every permit granted by this instance has been
    /// released (connection tasks own their permit until they return, so a
    /// nonzero count past the deadline means admission leaked).
    ///
    /// Synchronization is event-based: `ObservedPermit::drop` signals the
    /// shared `Notify` AFTER decrementing the counter, so the waiter arms a
    /// `Notified` future FIRST and only then re-checks the atomic — a
    /// release that lands between arming and the re-check still wakes the
    /// future through `notify_waiters` because the permit cannot drop twice
    /// and the drop that raced is the one that decremented to zero before
    /// signalling. No sleep polling; the whole wait is bounded by
    /// `timeout_at`.
    pub(crate) async fn await_permits_released(&self, case: &str, input: &[u8]) {
        let deadline = tokio::time::Instant::now() + PERMIT_RELEASE_TIMEOUT;
        let notify = self.admission().released();
        loop {
            if self.admission().live() == 0 {
                return;
            }
            // Arm before re-checking: pin the future, enable it, then read
            // the atomic again so no release event is lost between the two.
            let notified = notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.admission().live() == 0 {
                return;
            }
            if tokio::time::timeout_at(deadline, notified.as_mut())
                .await
                .is_err()
            {
                panic!(
                    "{}",
                    case_failure(
                        case,
                        None,
                        input,
                        "production admission did not release the connection permit in time"
                    )
                );
            }
        }
    }

    /// Cancels the production listener and joins its task under the
    /// watchdog; the serve result must be `Ok(())`.
    pub(crate) async fn shutdown(self) {
        self.shutdown.cancel();
        let joined = tokio::time::timeout(PHASE_TIMEOUT, self.task).await;
        assert!(
            matches!(joined, Ok(Ok(Ok(())))),
            "production serve task did not shut down cleanly: {:?}",
            joined
        );
    }
}

/// Drives `input` against a fresh production listener instance.
pub(crate) async fn drive(input: &[u8]) -> StackOutcome {
    let harness = start().await;
    let outcome = harness.drive(input).await;
    harness.shutdown().await;
    outcome
}

/// Asserts the observed HTTP status, naming the case and the input hex.
pub(crate) fn assert_status(outcome: &StackOutcome, expected: u16, case: &str, input: &[u8]) {
    assert_eq!(
        outcome.status,
        Some(expected),
        "{}",
        case_failure(
            case,
            None,
            input,
            &format!("expected status {expected}, got {:?}", outcome.status)
        )
    );
}

/// Failure message wrapper naming the case and the truncated hex input.
pub(crate) fn case_message(case: &str, input: &[u8], detail: &str) -> String {
    case_failure(case, None, input, detail)
}

/// Failure message for a head the parser should have refused with `status`.
pub(crate) fn head_refusal_message(case: &str, input: &[u8], status: Option<u16>) -> String {
    case_failure(
        case,
        None,
        input,
        &format!("expected head refusal 400, got {status:?}"),
    )
}

/// The accepted single Authorization value, derived from this suite's own
/// fixture producer: the bytes the local `RequestModel::fixed` emits for its
/// Content-Type header field.
pub(crate) fn seed_header_value() -> Vec<u8> {
    let model = RequestModel::fixed("POST", TARGET, &unauthorized_body());
    let (name, value) = model
        .headers
        .first()
        .expect("fixture encoder always emits one derived header");
    assert_eq!(name, "Content-Type");
    value.as_bytes().to_vec()
}

/// Hex-encodes at most the first 128 bytes of `input`, marking truncation.
/// Test-local copy of the hostile-input diagnostics helper; no machine paths.
fn hex_head(input: &[u8]) -> String {
    let end = input.len().min(128);
    let mut out = String::with_capacity(end * 2 + 3);
    for byte in &input[..end] {
        out.push_str(&format!("{byte:02x}"));
    }
    if input.len() > end {
        out.push_str("..+");
    }
    out
}

/// Builds a failure message with case name, optional byte offset and the
/// truncated hex input.
pub(crate) fn case_failure(
    case: &str,
    offset: Option<usize>,
    input: &[u8],
    detail: &str,
) -> String {
    let prefix = match offset {
        Some(offset) => format!("case {case} offset {offset}"),
        None => format!("case {case}"),
    };
    format!("{prefix}: {detail}; hex {}", hex_head(input))
}

/// Fixed-length body; Content-Length is derived from the bytes.
struct FixedBody(Vec<u8>);

/// Test-local HTTP/1 request model: method, target, extra headers and a
/// fixed body. Headers and lengths are always derived by
/// `RequestModel::encode`; no raw request literals are copied from other
/// suites.
struct RequestModel {
    /// Request method (token-safe ASCII).
    method: String,
    /// Request target (no spaces or control bytes).
    target: String,
    /// Extra header fields, excluding the derived framing headers.
    headers: Vec<(String, String)>,
    /// Fixed body bytes.
    body: FixedBody,
}

impl RequestModel {
    /// Builds a fixed-body request with an application/msgpack content type.
    fn fixed(method: &str, target: &str, body: &[u8]) -> Self {
        Self {
            method: method.to_owned(),
            target: target.to_owned(),
            headers: vec![(
                String::from("Content-Type"),
                String::from("application/msgpack"),
            )],
            body: FixedBody(body.to_vec()),
        }
    }

    /// Encodes the model onto the wire; deterministic for a given model.
    fn encode(&self) -> Vec<u8> {
        let mut wire = Vec::new();
        wire.extend_from_slice(self.method.as_bytes());
        wire.push(b' ');
        wire.extend_from_slice(self.target.as_bytes());
        wire.extend_from_slice(b" HTTP/1.1\r\n");
        // Derived Host header: hyper's HTTP/1 server rejects HTTP/1.1
        // requests without one, so every fixture carries this fixed value.
        wire.extend_from_slice(b"Host: shamir.test\r\n");
        for (name, value) in &self.headers {
            wire.extend_from_slice(name.as_bytes());
            wire.extend_from_slice(b": ");
            wire.extend_from_slice(value.as_bytes());
            wire.extend_from_slice(b"\r\n");
        }
        wire.extend_from_slice(b"Content-Length: ");
        wire.extend_from_slice(self.body.0.len().to_string().as_bytes());
        wire.extend_from_slice(b"\r\n\r\n");
        wire.extend_from_slice(&self.body.0);
        wire
    }
}

/// Fixed-seed xorshift64* generator used only by this suite's tests.
/// No dependence on wall clock, thread state or environment; the same seed
/// always produces the same byte stream so failures are reproducible.
pub(crate) struct Xorshift {
    state: u64,
}

impl Xorshift {
    /// Creates a generator from a nonzero fixed seed (zero is folded to one).
    pub(crate) fn new(seed: u64) -> Self {
        Self {
            state: if seed == 0 { 1 } else { seed },
        }
    }

    /// Produces the next 64 pseudorandom bits.
    pub(crate) fn next_u64(&mut self) -> u64 {
        let mut x = self.state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.state = x;
        x.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    /// Produces a value in `0..bound`; returns 0 when `bound` is zero.
    pub(crate) fn below(&mut self, bound: usize) -> usize {
        if bound == 0 {
            return 0;
        }
        (self.next_u64() % bound as u64) as usize
    }
}
