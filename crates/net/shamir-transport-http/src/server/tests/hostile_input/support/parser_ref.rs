//! Reference-parser harnesses: the real Hyper HTTP/1 parser wired like
//! `serve_inner` (`src/server/accept.rs:202`; Builder caps `:321-325`), and
//! the full pre-auth stack through `crate::server::service::handle`
//! (`src/server/service.rs:33`) so body-cap/budget accounting
//! (`src/server/service.rs:186-244`) is observable around refusals.

use crate::config::{Endpoint, EndpointSet, HttpLimits, HttpServerConfig};
use crate::framing::guarded_io::GuardedIo;
use crate::gate::{
    AuthHeader, ExecOutcome, ExecStatus, GateDecision, PeerInfo, RestExecutor, TokenGate,
};
use crate::server::accept::NoWs;
use crate::server::routes::NoLogin;
use crate::server::service::{handle, Context};
use bytes::Bytes;
use http::header::CONTENT_LENGTH;
use http::header::CONTENT_TYPE;
use http::{Request, Response};
use http_body_util::{BodyExt, Full};
use hyper::server::conn::http1::Builder;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use std::collections::VecDeque;
use std::convert::Infallible;
use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::str::FromStr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{ready, Context as TaskContext, Poll};
use std::time::Duration;
use tokio::io::duplex;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::sync::mpsc;

/// Header cap passed to Hyper, matching the configured scanner cap.
pub(crate) const MAX_HEADERS_USED: usize = 64;

/// What the reference parser observed for one request head.
pub(crate) enum ParsedOutcome {
    /// Hyper passed the head to the service; decoded fields follow.
    Served(HeadObserved),
    /// Hyper refused the head before the service; the status line follows.
    Refused(String),
    /// The harness itself timed out or a task failed. This is a test
    /// failure, never a parser refusal: timeouts are asserted, never
    /// classified as acceptance or refusal.
    TimedOut(String),
}

/// Decoded values of an accepted request (compared against the model, not
/// against raw bytes).
pub(crate) struct HeadObserved {
    /// Request method as parsed by Hyper.
    pub(crate) method: String,
    /// Request path as parsed by Hyper.
    pub(crate) target: String,
    /// Declared Content-Length as parsed by Hyper, if any.
    pub(crate) content_length: Option<u64>,
    /// Content-Type value as parsed by Hyper, if any.
    pub(crate) content_type: Option<String>,
    /// Body bytes Hyper delivered from the declared or chunked framing.
    pub(crate) body: Vec<u8>,
}

impl ParsedOutcome {
    /// Asserts the harness did not time out. A timeout is a distinct test
    /// failure: the two-second watchdog only fires at await points inside
    /// the harness futures and can never preempt the CPU-only loops in this
    /// suite that never await (those are bounded by construction).
    pub(crate) fn ensure_live(&self, case: &str, input: &[u8]) {
        if let ParsedOutcome::TimedOut(phase) = self {
            panic!(
                "{}",
                super::case_failure(
                    case,
                    None,
                    input,
                    &format!(
                        "harness timeout/failure in phase {phase} (the 2s watchdog only \
                         fires at await points; it cannot preempt CPU-only loops that never await)"
                    )
                )
            );
        }
    }
}

/// Two-second watchdog. A timeout cannot preempt a CPU loop that never
/// awaits; every loop in this suite is bounded by construction, so the
/// watchdog only fires at await points inside the harness futures.
const PHASE_TIMEOUT: Duration = Duration::from_secs(2);
/// Duplex capacity: deliberately far below the request sizes used here so
/// a concurrent writer cannot fit its whole payload into the buffer at
/// once and the parser genuinely observes fragmented delivery.
const DUPLEX_CAPACITY: usize = 512;

/// Two-second watchdog diagnostic returned by the harness helpers: the
/// phase that timed out or otherwise failed, or `None` when everything
/// completed in time. The watchdog only fires at await points; it cannot
/// preempt CPU-only loops that never await (those are bounded by
/// construction).
type HarnessPhase = Option<String>;

/// Starts the Hyper connection and a request writer concurrently: the
/// writer delivers `segments` to the duplex client half in order, yielding
/// between segments and shutting down the write side, then drains the
/// response. With [`DUPLEX_CAPACITY`] far below the payload size the
/// server-side reads are genuinely fragmented. Writer write results,
/// response-read results, the connection result and each phase timeout are
/// surfaced distinctly in the returned phases; a timeout is never converted
/// into a refusal.
async fn run_hyper_connection<E>(
    connection: impl std::future::Future<Output = Result<(), E>> + Send + 'static,
    mut client: tokio::io::DuplexStream,
    segments: &[&[u8]],
) -> (HarnessPhase, HarnessPhase, HarnessPhase, Vec<u8>)
where
    E: std::fmt::Display + Send + 'static,
{
    let connection_task = tokio::spawn(async move {
        match tokio::time::timeout(PHASE_TIMEOUT, connection).await {
            Err(_) => Some(String::from("connection-timeout")),
            Ok(Ok(())) => None,
            Ok(Err(error)) => Some(format!("connection-error: {error}")),
        }
    });
    let writer = async {
        let mut write_phase: HarnessPhase = None;
        let mut write_failed = false;
        for (index, segment) in segments.iter().enumerate() {
            match tokio::time::timeout(PHASE_TIMEOUT, client.write_all(segment)).await {
                Err(_) => {
                    write_phase = Some(format!("request-write-{index}-timeout"));
                    break;
                }
                Ok(Err(error)) => {
                    // The connection may legitimately close after a parser
                    // refusal; this is surfaced distinctly and classified
                    // below from the response, never silently dropped.
                    write_phase = Some(format!("request-write-{index}-error: {error}"));
                    write_failed = true;
                    break;
                }
                Ok(Ok(())) => {}
            }
            tokio::task::yield_now().await;
        }
        if !write_failed {
            match tokio::time::timeout(PHASE_TIMEOUT, client.shutdown()).await {
                Err(_) => {
                    write_phase = write_phase.or(Some(String::from("client-shutdown-timeout")));
                }
                // A peer write error may legitimately follow the parser's
                // early close; it is preserved with its text and classified
                // from the parser outcome below, never silently dropped and
                // never allowed to override a valid parser refusal.
                Ok(Err(error)) => {
                    write_phase = write_phase.or(Some(format!("client-shutdown-error: {error}")));
                }
                Ok(Ok(())) => {}
            }
        }
        let mut response = Vec::new();
        let read_phase =
            match tokio::time::timeout(PHASE_TIMEOUT, client.read_to_end(&mut response)).await {
                Err(_) => Some(String::from("response-read-timeout")),
                Ok(Err(error)) => Some(format!("response-read-error: {error}")),
                Ok(Ok(_)) => None,
            };
        (write_phase, read_phase, response)
    };
    let (writer_result, connection_result) = tokio::join!(writer, connection_task);
    let connection_phase: HarnessPhase = match connection_result {
        // A panicked or failed connection task is an actual harness failure.
        Err(_) => Some(String::from("connection-task-failed")),
        Ok(inner) => inner,
    };
    let (write_phase, read_phase, response) = writer_result;
    (connection_phase, write_phase, read_phase, response)
}

/// Test-only adapter around the server-side duplex that caps every
/// `poll_read` at the remaining bytes of the currently supplied segment.
/// The in-memory duplex can coalesce consecutive writes, so yielding
/// between `write_all`s alone does not prove that Hyper's `AsyncRead`
/// observed a read boundary at the requested split; this wrapper forces a
/// separate read per segment, so split cases necessarily pass through
/// separate reads. `AsyncWrite` delegates unchanged. No unsafe code and no
/// new dependency: the read goes through an owned, initialized scratch
/// buffer (`ReadBuf::new`) stored in the wrapper and is copied into the
/// caller's buffer.
struct SegmentCapped<T> {
    inner: T,
    /// Remaining byte count of each pending segment, in write order.
    remaining: VecDeque<usize>,
    /// Owned initialized scratch used for the bounded inner read.
    scratch: Vec<u8>,
}

impl<T: AsyncRead + AsyncWrite + Unpin> SegmentCapped<T> {
    fn new(inner: T, segments: &[&[u8]]) -> Self {
        Self {
            inner,
            remaining: segments.iter().map(|segment| segment.len()).collect(),
            scratch: Vec::new(),
        }
    }
}

impl<T: AsyncRead + Unpin> AsyncRead for SegmentCapped<T> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        while this.remaining.front().is_some_and(|&left| left == 0) {
            this.remaining.pop_front();
        }
        let Some(&mut left) = this.remaining.front_mut() else {
            return Pin::new(&mut this.inner).poll_read(cx, buf);
        };
        let cap = left.min(buf.remaining());
        if cap == 0 {
            return Pin::new(&mut this.inner).poll_read(cx, buf);
        }
        this.scratch.clear();
        this.scratch.resize(cap, 0);
        let mut scratch_buf = ReadBuf::new(&mut this.scratch);
        ready!(Pin::new(&mut this.inner).poll_read(cx, &mut scratch_buf))?;
        let filled_len = scratch_buf.filled().len();
        // `initialize_unfilled_to` returns an initialized `&mut [u8]`, so
        // the filled bytes are copied with a plain slice copy (no unsafe,
        // no per-byte write).
        buf.initialize_unfilled_to(filled_len)
            .copy_from_slice(scratch_buf.filled());
        buf.advance(filled_len);
        this.remaining[0] -= filled_len;
        Poll::Ready(Ok(()))
    }
}

impl<T: AsyncWrite + Unpin> AsyncWrite for SegmentCapped<T> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.get_mut().inner).poll_write(cx, buf)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_shutdown(cx)
    }
}

/// Serves one Hyper HTTP/1 connection on `server` while the request bytes
/// (`segments`, written concurrently by the harness writer) are delivered
/// to `client`, and reports whether the service was reached (and with what)
/// or the parser refused the head.
pub(crate) async fn serve_hyper_on(
    server: tokio::io::DuplexStream,
    client: tokio::io::DuplexStream,
    segments: &[&[u8]],
) -> ParsedOutcome {
    let observed: Arc<Mutex<Option<HeadObserved>>> = Arc::new(Mutex::new(None));
    let harness_error: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let observed_in_service = Arc::clone(&observed);
    let error_in_service = Arc::clone(&harness_error);
    let service = service_fn(move |request: Request<hyper::body::Incoming>| {
        let observed = Arc::clone(&observed_in_service);
        let harness_error = Arc::clone(&error_in_service);
        async move {
            let content_length = request
                .headers()
                .get(CONTENT_LENGTH)
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.parse::<u64>().ok());
            let content_type = request
                .headers()
                .get(CONTENT_TYPE)
                .and_then(|value| value.to_str().ok())
                .map(str::to_owned);
            // The two-second phase timeout and the Hyper body error are
            // handled inline: a failed collect is always recorded as a
            // typed harness error and the body is empty, so the outcome
            // can never be classified as an empty-body acceptance; the
            // classification below turns any recorded body error into a
            // typed parser refusal before a Served outcome is produced.
            let method = request.method().as_str().to_owned();
            let target = request.uri().path().to_owned();
            let (body, body_error) =
                match tokio::time::timeout(PHASE_TIMEOUT, BodyExt::collect(request.into_body()))
                    .await
                {
                    Err(_) => (Vec::new(), Some(String::from("body-collect-timeout"))),
                    Ok(Err(error)) => (Vec::new(), Some(format!("body-error: {error}"))),
                    Ok(Ok(collected)) => (collected.to_bytes().to_vec(), None),
                };
            *harness_error.lock().expect("harness error lock") = body_error;
            let mut slot = observed.lock().expect("observed lock");
            *slot = Some(HeadObserved {
                method,
                target,
                content_length,
                content_type,
                body,
            });
            drop(slot);
            Ok::<_, Infallible>(Response::new(Full::new(Bytes::new())))
        }
    });
    let mut builder = Builder::new();
    builder.keep_alive(false).max_headers(MAX_HEADERS_USED);
    // Production order (accept.rs:279-326): the guarded reader sits between
    // the connection and Hyper, so a scanner refusal is typed by GuardedIo
    // before Hyper can observe the head.
    let (_hold_tx, hold_rx) = mpsc::channel::<Box<dyn Send + Sync>>(1);
    let guarded = GuardedIo::new(server, 8192, MAX_HEADERS_USED, false, false, hold_rx);
    let connection =
        builder.serve_connection(TokioIo::new(SegmentCapped::new(guarded, segments)), service);
    let (connection_phase, write_phase, read_phase, response) =
        run_hyper_connection(connection, client, segments).await;
    let body_error = harness_error.lock().expect("harness error lock").take();
    let taken = observed.lock().expect("observed lock").take();
    // Actual harness failures first: watchdog expiry, task panic, or a
    // genuine I/O timeout. These are asserted by the tests and can never be
    // classified as acceptance or refusal.
    for failure in [&connection_phase, &write_phase, &read_phase]
        .into_iter()
        .flatten()
    {
        if failure.contains("timeout") || failure == "connection-task-failed" {
            return ParsedOutcome::TimedOut(failure.clone());
        }
    }
    // An incomplete declared body (Hyper body error) is a typed parser
    // refusal, not a harness failure.
    if let Some(error) = body_error {
        if error == "body-collect-timeout" {
            return ParsedOutcome::TimedOut(error);
        }
        return ParsedOutcome::Refused(format!("incomplete-body: {error}"));
    }
    if let Some(head) = taken {
        return ParsedOutcome::Served(head);
    }
    // A malformed head surfaces as a Hyper connection error (for example
    // "connection error: invalid HTTP...", not a parse abort). With no
    // service request observed and a completed/closed test input, this is
    // the typed parser refusal; peer write/read errors that follow the
    // parser's early close are reported alongside but never override it.
    if let Some(connection_error) = connection_phase {
        let mut detail = connection_error;
        if let Some(write) = write_phase {
            detail.push_str(&format!("; peer-write {write}"));
        }
        if let Some(read) = read_phase {
            detail.push_str(&format!("; peer-read {read}"));
        }
        return ParsedOutcome::Refused(detail);
    }
    // No parser outcome and no connection error, but the peer side failed:
    // a genuine harness I/O failure.
    if let Some(write) = write_phase.or(read_phase) {
        return ParsedOutcome::TimedOut(write);
    }
    ParsedOutcome::Refused(String::from_utf8_lossy(&response).to_string())
}

/// Drives the whole request as a single segment through a real Hyper
/// HTTP/1 connection over an in-memory duplex with the same header cap as
/// the guarded listener. The writer runs concurrently with the connection.
pub(crate) async fn drive_hyper(input: &[u8]) -> ParsedOutcome {
    let (client, server) = duplex(DUPLEX_CAPACITY);
    serve_hyper_on(server, client, &[input]).await
}

/// Drives the request split at `split` as two concurrently written
/// segments, so Hyper's parser actually observes the fragmented feed at
/// that point instead of one buffered write. The server-side duplex is
/// wrapped in [`SegmentCapped`], so each segment necessarily passes
/// through a separate `poll_read` even when the duplex coalesces the
/// underlying writes.
pub(crate) async fn drive_hyper_split(input: &[u8], split: usize) -> ParsedOutcome {
    let (client, server) = duplex(DUPLEX_CAPACITY);
    serve_hyper_on(server, client, &[&input[..split], &input[split..]]).await
}

struct AllowGate;

impl TokenGate for AllowGate {
    type Grant = ();

    async fn authenticate(
        &self,
        _auth: AuthHeader<'_>,
        _endpoint: Endpoint,
        _peer: PeerInfo,
    ) -> GateDecision<Self::Grant> {
        GateDecision::Allow(())
    }

    fn still_valid(&self, _grant: &Self::Grant) -> bool {
        true
    }
}

/// Echo executor that counts every invocation, making "the request service
/// was not reached" observable for refusal cases.
struct EchoExecutor {
    calls: AtomicUsize,
}

impl EchoExecutor {
    fn new() -> Self {
        Self {
            calls: AtomicUsize::new(0),
        }
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl RestExecutor<()> for EchoExecutor {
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

impl EchoExecutor {
    fn execute_body(
        &self,
        _grant: &(),
        body: Bytes,
    ) -> impl std::future::Future<Output = ExecOutcome> + Send + '_ {
        self.calls.fetch_add(1, Ordering::SeqCst);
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
    /// HTTP status line of the response.
    pub(crate) status_line: String,
    /// Body-budget bytes reserved when the response completed (baseline 0).
    pub(crate) budget_in_use: usize,
    /// How many times the request service executor ran (0 for refusals).
    pub(crate) execute_calls: usize,
    /// Harness-level timeout/failure phase, if any. Always a test failure;
    /// every caller must assert this is `None`.
    pub(crate) harness_timeout: Option<String>,
}

/// Drives the bytes through `service::handle` behind Hyper with a
/// caller-supplied body cap and shared budget, mirroring `serve_inner`.
pub(crate) async fn drive_with_budget(
    input: &[u8],
    max_body_bytes: usize,
    budget_cap: usize,
) -> StackOutcome {
    let budget = Arc::new(crate::budget::BodyBudget::new(budget_cap));
    let cfg = Arc::new(HttpServerConfig {
        limits: HttpLimits::new(max_body_bytes, Arc::clone(&budget)),
        endpoints: EndpointSet {
            rest: true,
            ws: false,
        },
        tls: None,
        hsts: false,
        forbidden_body: Arc::new(|_, _| crate::config::GateDenialResponse {
            status: http::StatusCode::FORBIDDEN,
            body: Bytes::new(),
        }),
        ping_body: Bytes::new(),
    });
    let (hold_tx, _hold_rx) = mpsc::channel::<Box<dyn Send + Sync>>(1);
    let executor = Arc::new(EchoExecutor::new());
    let context = Arc::new(Context {
        cfg: Arc::clone(&cfg),
        gate: Arc::new(AllowGate),
        exec: Arc::clone(&executor),
        peer: PeerInfo {
            addr: SocketAddr::from_str("127.0.0.1:40000").expect("static peer address"),
            tls: false,
            forwarded_for: Vec::new(),
        },
        holds: hold_tx,
        ws: Arc::new(NoWs),
        upgrade: tokio::sync::Mutex::new(None),
        login: Arc::new(NoLogin),
        write_timeout_override: Arc::new(std::sync::atomic::AtomicU64::new(0)),
    });
    let (client, server) = duplex(DUPLEX_CAPACITY);
    let service_context = Arc::clone(&context);
    let service = service_fn(move |request: Request<hyper::body::Incoming>| {
        let context = Arc::clone(&service_context);
        // `handle` already returns the `Result` the Hyper service must
        // produce; returning it directly avoids a nested-Result mismatch.
        async move { handle(request, context).await }
    });
    let mut builder = Builder::new();
    builder.keep_alive(false).max_headers(MAX_HEADERS_USED);
    let connection = builder.serve_connection(TokioIo::new(server), service);
    let (connection_phase, write_phase, read_phase, response) =
        run_hyper_connection(connection, client, &[input]).await;
    let failure = connection_phase.or(write_phase).or(read_phase);
    let status_line = String::from_utf8_lossy(&response)
        .lines()
        .next()
        .unwrap_or_default()
        .to_owned();
    StackOutcome {
        status_line,
        budget_in_use: budget.in_use(),
        execute_calls: executor.calls(),
        harness_timeout: failure,
    }
}
