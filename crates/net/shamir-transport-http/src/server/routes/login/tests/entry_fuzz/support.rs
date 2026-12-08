//! Recording login-routes hook and the harness that drives raw wire bytes
//! through `handle_login` behind the real Hyper HTTP/1 parser and
//! `GuardedIo`, mirroring the sibling route tests' `exchange` shape.

use crate::gate::PeerInfo;
use crate::server::routes::{handle_login, LoginHead, LoginResponse, LoginRoutes};
use bytes::Bytes;
use http::StatusCode;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{duplex, AsyncReadExt, AsyncWriteExt};

/// Fixed-body HTTP/1 request encoder for the login fuzz cases; Host and
/// Content-Length are derived, the content type is application/msgpack
/// (the same wire shape as the `hostile_input` fixture, which is not
/// reachable from this subtree).
pub(crate) struct RequestModel {
    method: String,
    target: String,
    body: Vec<u8>,
}

impl RequestModel {
    /// Builds a fixed-body request.
    pub(crate) fn fixed(method: &str, target: &str, body: &[u8]) -> Self {
        Self {
            method: method.to_owned(),
            target: target.to_owned(),
            body: body.to_vec(),
        }
    }

    /// Encodes the model onto the wire; deterministic for a given model.
    pub(crate) fn encode(&self) -> Vec<u8> {
        // Production `GuardedIo` scanner requires CRLF line endings, so the
        // producer emits explicit CR LF bytes instead of a multiline literal
        // (whose bare LF endings would be rejected before `handle_login`).
        let mut wire = format!(
            "{} {} HTTP/1.1\r\nHost: shamir.test\r\nContent-Type: application/msgpack\r\nContent-Length: {}\r\n\r\n",
            self.method, self.target, self.body.len()
        )
        .into_bytes();
        wire.extend_from_slice(&self.body);
        wire
    }
}

/// Fixed-seed xorshift64* generator: deterministic, no clock or environment.
pub(crate) struct Xorshift {
    state: u64,
}

impl Xorshift {
    /// Creates a generator from a fixed seed (zero is folded to one).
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
/// Two-second watchdog. A timeout cannot preempt a CPU loop that never
/// awaits; every loop in this suite is bounded by construction.
pub(crate) const PHASE_TIMEOUT: Duration = Duration::from_secs(2);

/// Route body limit the fixture hook reports (route_handler caps it at
/// 4096 for `/begin`).
pub(crate) const BEGIN_LIMIT: usize = 4096;

/// Login routes the fixture suite targets; the refusal-hook filter and the
/// request heads share these constants so the traced route is the same one
/// the producer encodes into the wire (never a duplicated literal).
pub(crate) const ROUTE: &str = "/shamir/v1/auth/begin";

/// Second login route the production refusal hook forwards (`/finish`).
pub(crate) const FINISH_ROUTE: &str = "/shamir/v1/auth/finish";

/// Login hook that records what reached `handle` and every refusal.
pub(crate) struct RecordingRoutes {
    handle_bodies: Mutex<Vec<Vec<u8>>>,
    refusals: Mutex<Vec<(Vec<u8>, u16)>>,
}

impl RecordingRoutes {
    /// Creates an empty recording hook.
    pub(crate) fn new() -> Self {
        Self {
            handle_bodies: Mutex::new(Vec::new()),
            refusals: Mutex::new(Vec::new()),
        }
    }

    /// Bodies that reached `handle`, in order.
    pub(crate) fn handle_bodies(&self) -> Vec<Vec<u8>> {
        self.handle_bodies
            .lock()
            .expect("handle bodies lock")
            .clone()
    }

    /// (route, status) pairs reported through `refused`.
    pub(crate) fn refusals(&self) -> Vec<(Vec<u8>, u16)> {
        self.refusals.lock().expect("refusals lock").clone()
    }
}

impl LoginRoutes for RecordingRoutes {
    type Permit = ();

    fn enabled(&self) -> bool {
        true
    }

    async fn admit_head(
        &self,
        _route: &[u8],
        _head: LoginHead<'_>,
        _peer: PeerInfo,
    ) -> Result<Self::Permit, LoginResponse> {
        Ok(())
    }

    async fn handle(
        &self,
        _route: Bytes,
        _permit: Arc<Self::Permit>,
        body: Bytes,
    ) -> LoginResponse {
        self.handle_bodies
            .lock()
            .expect("handle bodies lock")
            .push(body.to_vec());
        LoginResponse::new(StatusCode::OK, body)
    }

    fn refused(&self, route: &[u8], status: StatusCode) {
        self.refusals
            .lock()
            .expect("refusals lock")
            .push((route.to_vec(), status.as_u16()));
    }

    fn body_limit(&self, _route: &[u8]) -> usize {
        BEGIN_LIMIT
    }
}

/// HTTP status code of the response line, when one arrived.
pub(crate) fn status_of(output: &[u8]) -> Option<u16> {
    String::from_utf8_lossy(output)
        .lines()
        .next()
        .and_then(|line| line.split(' ').nth(1))
        .and_then(|code| code.parse::<u16>().ok())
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

/// Drives `wire` through `handle_login` with a fresh recording hook.
pub(crate) async fn exchange(case: &str, wire: &[u8]) -> (Arc<RecordingRoutes>, Option<u16>) {
    let hook = Arc::new(RecordingRoutes::new());
    let status = exchange_with_hook(case, wire, Arc::clone(&hook)).await;
    (hook, status)
}

/// Drives `wire` through `handle_login` with the given recording hook, so a
/// refusal and its valid control can run on the SAME instance in one test.
pub(crate) async fn exchange_with_hook(
    case: &str,
    wire: &[u8],
    hook: Arc<RecordingRoutes>,
) -> Option<u16> {
    let (mut client, server) = duplex(8192);
    let (hold_tx, hold_rx) = tokio::sync::mpsc::channel(1);
    let peer = PeerInfo {
        addr: "127.0.0.1:1".parse().expect("address"),
        tls: false,
        forwarded_for: Vec::new(),
    };
    let service_hook = Arc::clone(&hook);
    let service = service_fn(move |request| {
        let hook = Arc::clone(&service_hook);
        let peer = peer.clone();
        async move {
            Ok::<_, std::convert::Infallible>(
                handle_login(
                    request,
                    hook,
                    peer,
                    false,
                    tokio::time::Instant::now(),
                    Duration::from_secs(20),
                    Arc::new(std::sync::atomic::AtomicU64::new(0)),
                )
                .await,
            )
        }
    });
    let hook_for_guard = Arc::clone(&hook);
    let begin = ROUTE.as_bytes();
    let finish = FINISH_ROUTE.as_bytes();
    let io = TokioIo::new(
        crate::framing::guarded_io::GuardedIo::new(server, 8192, 64, false, false, hold_rx)
            .with_login_errors(true)
            .with_refusal_hook(Arc::new(move |route: &[u8], status: u16| {
                if route == begin || route == finish {
                    if let Ok(status) = StatusCode::from_u16(status) {
                        hook_for_guard.refused(route, status);
                    }
                }
            })),
    );
    // Guard wiring mirrors the production accept loop exactly
    // (`src/server/accept.rs:287-297`): login errors enabled (the recording
    // hook is `enabled() == true`, like accept.rs:287's `login.enabled()`) so
    // framing-stage refusals reach the refusal hook, and the hook forwards
    // only `/begin`/`/finish` routes to `refused`. The GuardedIo scanner
    // rejects malformed or overflowing Content-Length heads itself
    // (`src/framing/scanner.rs:150-159`: empty/non-digit or checked-mul
    // overflow → `Verdict::BadRequest`; `src/framing/guarded_io.rs:203-216`
    // `report_refusal` → hook) BEFORE `handle_login` ever runs, so the
    // scanner-stage status is observed here through the hook.
    drop(hold_tx);
    // Spawn the server leg; its JoinHandle is awaited and classified below.
    let task = tokio::spawn(http1::Builder::new().serve_connection(io, service));
    /// What the client side of the exchange produced, with every IO phase
    /// classified instead of discarded.
    struct ClientIo {
        /// Bytes read before EOF or error.
        output: Vec<u8>,
        /// Write or half-close failure detail, when either failed; `None`
        /// means the full request reached the socket writer cleanly.
        write_failure: Option<String>,
        /// Read failure detail, when the read-to-end errored; `None` means a
        /// clean EOF was observed.
        read_failure: Option<String>,
    }
    let write_and_read = async {
        let mut write_failure = None;
        if let Err(error) = client.write_all(wire).await {
            write_failure = Some(format!("request write failed: {error}"));
        }
        if write_failure.is_none() {
            if let Err(error) = client.shutdown().await {
                write_failure = Some(format!("half-close failed: {error}"));
            }
        }
        let mut output = Vec::new();
        let read_failure = match client.read_to_end(&mut output).await {
            Ok(_) => None,
            Err(error) => Some(format!(
                "read-to-end failed after {} bytes: {error}",
                output.len()
            )),
        };
        ClientIo {
            output,
            write_failure,
            read_failure,
        }
    };
    let ClientIo {
        output,
        write_failure,
        read_failure,
    } = match tokio::time::timeout(PHASE_TIMEOUT, write_and_read).await {
        Ok(client_io) => client_io,
        Err(_) => {
            panic!(
                "case {case}: exchange exceeded 2s (watchdog only fires at await points); hex {}",
                hex_head(wire)
            );
        }
    };
    // The spawned `serve_connection` task's join result is classified, never
    // discarded: a propagated task panic is a harness failure; a Hyper
    // connection error after the client's own close is the normal end of a
    // single-request leg and is not a refusal inference.
    match tokio::time::timeout(PHASE_TIMEOUT, task).await {
        Err(_) => panic!(
            "case {case}: serve_connection task did not finish within 2s of the exchange; hex {}",
            hex_head(wire)
        ),
        Ok(Err(join_error)) => panic!(
            "case {case}: serve_connection task panicked: {join_error}; hex {}",
            hex_head(wire)
        ),
        Ok(Ok(Err(error))) => {
            // Observed only when the exchange produced no typed response;
            // beside a typed response it is the server closing first.
            if status_of(&output).is_none() {
                panic!(
                    "case {case}: serve_connection errored with no typed response: {error}; \
                     write {:?}, read {:?}; hex {}",
                    write_failure,
                    read_failure,
                    hex_head(wire)
                );
            }
        }
        Ok(Ok(Ok(()))) => {}
    }
    // Structured IO classification: a client write/read failure beside NO
    // typed HTTP response is a finding, never an accepted success; beside a
    // typed response it is the server winning the race to close.
    if (write_failure.is_some() || read_failure.is_some()) && status_of(&output).is_none() {
        panic!(
            "case {case}: client socket IO failed with no observed typed HTTP response \
             (write: {write_failure:?}, read: {read_failure:?}); hex {}",
            hex_head(wire)
        );
    }
    status_of(&output)
}
