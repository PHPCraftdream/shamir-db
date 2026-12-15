//! Hostile-input tests for the token WebSocket request dispatch consumer
//! `run_token_halves` (row 94): the real loop with a genuine in-memory
//! duplex `FrameReader`/`FrameWriter` pair, a real `TokenService` over a
//! temporary store, and request frames produced by the crate's own
//! envelope encoder (`RequestEnvelope::to_msgpack`). The control path
//! carries a `DbRequest::Ping` body (permitted by the WS token scope);
//! envelope-mutation corpora keep the builder-produced typed query
//! wrapped in `DbRequest::Execute`, which may be scope-denied after
//! dispatch but still exercises the full envelope decode path.
//! Refusals are observed as the loop's own typed outcomes: an
//! `invalid_envelope` `ErrorReply` (decode refusal at
//! `token_loop.rs:278-303`, no dispatch, loop stays alive for the valid
//! control fed on the SAME connection) or a loop termination with no
//! dispatch (session-id mismatch close, `token_loop.rs:304-311`), plus
//! the independent no-execution oracle: a shared atomic counting real
//! `PongHandler` executions. Reply frames are parsed through their REAL
//! 4-byte BE length prefix written by `encode_prereserved`
//! (`token_loop.rs:51-58`). Accepted mutations must decode to a value
//! that differs from the seed; a decode equal to the seed after a real byte change fails the case.
//!
//! No counting allocator exists in `shamir-sync`; the loop's frame cap
//! (`MAX_WS_FRAME_SIZE`, `token_loop.rs:245`) is asserted as
//! refusal-within-watchdog behaviour. Every individual hostile case runs
//! on a dedicated watchdog worker thread (32 MiB stack, `mpsc` `recv_timeout`
//! budget; the runtime is created inside the worker closure, and a
//! non-awaiting CPU loop cannot be preempted by the watchdog — expiry
//! only detects the missing completion signal and fails the case with
//! its name and the ≤128-byte input hex. The per-connection inner
//! deadline is absolute (never reset by reply output). The corpora here are
//! bounded small vectors; the map-field nesting bomb appends one unknown
//! field whose deep nested-array value the
//! decoder genuinely recurses into as an ignored value, refused by
//! rmp-serde's `depth_count!` guard (1.3.1, `decode.rs:51-63`).

use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde::Deserialize;
use shamir_connect::common::envelope::{RequestEnvelope, RequestEnvelopeView};
use shamir_connect::common::time::UnixNanos;
use shamir_connect::server::conn_services::ConnectionServices;
use shamir_connect::server::session::Session;
use shamir_connect::server::token::{
    OwnerFloors, TokenChannels, TokenId, TokenMode, TokenRecord, TokenState, Verified,
};
use shamir_connect::server::TokenSessionStore;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::Query;
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::wire::{preflight::BodyCodec, DbRequest};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

use super::token_fixture::{
    hex_head, inflate_bin_declared_len, locate_bin_field, replacement_triples, with_watchdog,
    RecordingAppender, CASE_BUDGET,
};
use crate::connection::token_ws::{run_token_halves, ErrorReply};
use crate::framer::{FrameReader, FrameWriter, FramerError};
use crate::http_rest::NativeDbHandler;
use crate::http_ws::{TokenLoopContext, TokenWsCancelRegistry};
use crate::security::config::TokensConfig;
use crate::tokens::{TokenService, TokenServiceOptions};

mod corpus_verdicts;
mod depth_cap_tests;

/// Owner-floor stub: one fixed low floor (1) so every token record with
/// a realistic `created_at_ns` stays owner-valid under `still_valid`.
struct LowFloors;

impl OwnerFloors for LowFloors {
    fn floor_if_present(&self, _user_id: &[u8; 16]) -> Option<u64> {
        Some(1)
    }
}

/// Native dispatch stub counting executions: the shared atomic is the
/// independent no-execution state oracle for refusals.
struct PongHandler {
    executions: Arc<AtomicUsize>,
}

impl NativeDbHandler for PongHandler {
    fn handle_decoded<'a>(
        &'a self,
        _session: &'a Session,
        _request: DbRequest,
        _conn: &'a ConnectionServices,
        _codec: BodyCodec,
    ) -> Pin<Box<dyn std::future::Future<Output = Result<Vec<u8>, String>> + Send + 'a>> {
        self.executions.fetch_add(1, Ordering::Relaxed);
        Box::pin(async { Ok(b"pong".to_vec()) })
    }

    fn cleanup_session(&self, _sid: &[u8; 32]) {}
}

/// Mirrors of the loop's own reply envelopes, decoded from the REAL
/// `encode_prereserved` frame (4-byte BE length prefix + named msgpack).
#[derive(Debug, Deserialize)]
struct SuccessMirror {
    #[serde(rename = "rid")]
    rid: Option<u32>,
    #[serde(with = "serde_bytes")]
    res: Vec<u8>,
}

#[derive(Debug, Deserialize)]
struct ErrorMirror {
    #[serde(rename = "rid")]
    rid: Option<u32>,
    error: String,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum Reply {
    Success(SuccessMirror),
    Error(ErrorMirror),
}

/// In-memory reader half: one channel message per frame.
struct ChanReader {
    rx: mpsc::Receiver<Vec<u8>>,
}

impl FrameReader for ChanReader {
    async fn read_frame_into(&mut self, max: usize, buf: &mut Vec<u8>) -> Result<(), FramerError> {
        match self.rx.recv().await {
            Some(frame) => {
                if frame.len() > max {
                    return Err(FramerError::TooLarge {
                        actual: frame.len(),
                        max,
                    });
                }
                buf.extend_from_slice(&frame);
                Ok(())
            }
            None => Err(FramerError::PeerClose),
        }
    }
}

/// In-memory writer half: replies arrive with their length prefix.
struct ChanWriter {
    tx: mpsc::Sender<Vec<u8>>,
}

impl FrameWriter for ChanWriter {
    async fn write_frame_into(
        &mut self,
        payload: &[u8],
        _scratch: &mut Vec<u8>,
    ) -> Result<(), FramerError> {
        self.tx
            .send(payload.to_vec())
            .await
            .map_err(|_| FramerError::Io("peer reader dropped".to_owned()))
    }

    async fn write_frame_prereserved(&mut self, buf: Vec<u8>) -> Result<(), FramerError> {
        self.tx
            .send(buf)
            .await
            .map_err(|_| FramerError::Io("peer reader dropped".to_owned()))
    }

    async fn shutdown(&mut self) {}
}

/// One live fixture: real token service over a temporary store, a
/// verified token grant, and a session whose id the envelope must carry.
struct TokenFixture {
    _dir: tempfile::TempDir,
    service: Arc<TokenService>,
    registry: Arc<TokenWsCancelRegistry>,
    /// Fixed non-zero session id the fixture's session and every
    /// same-sid envelope carry.
    sid: [u8; 32],
    now_ns: u64,
    executions: Arc<AtomicUsize>,
}

impl TokenFixture {
    async fn open() -> Self {
        let dir = tempfile::TempDir::new().expect("token fixture tempdir");
        let now_ns = UnixNanos::try_now().expect("clock").as_u64();
        let audit = Arc::new(shamir_connect::server::audit_chain::AuditChainWriter::new(
            shamir_connect::server::audit_chain::AuditChain::new([0xbd; 32]),
            Arc::new(RecordingAppender::default())
                as Arc<dyn shamir_connect::server::audit_chain::AuditAppender>,
        ));
        let service = Arc::new(
            TokenService::open(TokenServiceOptions {
                data_dir: dir.path().join("tokens"),
                token_key: Zeroizing::new([9u8; 32]),
                owners: Arc::new(LowFloors),
                sessions: Arc::new(TokenSessionStore::new()),
                audit,
                config: TokensConfig::default(),
                read_only_node: false,
                clock: Arc::new(|| UnixNanos::try_now().ok().map(|now| now.as_u64())),
            })
            .await
            .expect("open token service"),
        );
        // Non-zero fixed sid: the loop requires the envelope's sid to
        // equal `ctx.session.session_id`, so fixture and session agree.
        let sid = [0x2A; 32];
        Self {
            _dir: dir,
            service,
            registry: Arc::new(TokenWsCancelRegistry::default()),
            sid,
            now_ns,
            executions: Arc::new(AtomicUsize::new(0)),
        }
    }

    /// Request-handler executions observed so far (no-execution oracle).
    fn executions(&self) -> usize {
        self.executions.load(Ordering::Relaxed)
    }

    fn ctx(&self) -> TokenLoopContext {
        let grant = Verified {
            state: Arc::new(TokenState::new(TokenRecord {
                id: [1u8; 16],
                owner_user_id: [2u8; 16],
                label: "fixture".to_owned(),
                mac: [0u8; 32],
                key_id: 0,
                format_version: 1,
                // Must exceed the owner floor (1) for `still_valid`.
                created_at_ns: self.now_ns,
                expires_at_ns: self.now_ns.saturating_add(6_000_000_000_000),
                mode: TokenMode::ReadWrite,
                channels: TokenChannels::Ws,
                databases: None,
                roles: Vec::new(),
                revoked_at_ns: None,
            })),
        };
        // Token origin: `authorize` rejects non-Token sessions, so the
        // loop's session must be built with `Session::for_token`.
        let session = Arc::new(Session::for_token(
            &grant,
            "token-fixture".to_owned(),
            self.now_ns,
            self.sid,
        ));
        TokenLoopContext {
            service: Arc::clone(&self.service),
            handler: Arc::new(PongHandler {
                executions: Arc::clone(&self.executions),
            }),
            grant: Arc::new(grant),
            session,
            expires_at_ns: self.now_ns.saturating_add(6_000_000_000_000),
            cancel: CancellationToken::new(),
            shutdown: CancellationToken::new(),
            max_in_flight: 2,
            ping_interval: Duration::from_secs(3600),
            pong_timeout: Duration::from_secs(3600),
            registration: Arc::clone(&self.registry).register(TokenId([1u8; 16])),
        }
    }
}

/// A live loop under an ABSOLUTE per-connection deadline (set once at
/// open, never reset by reply output): input frames, reply frames, and
/// the join handle. The input sender is deliberately kept alive until
/// [`LoopHarness::shutdown`] — loop teardown aborts the dispatch tasks
/// (`token_loop.rs:428-430`), so every successful handler reply must be
/// observed BEFORE the input sender is dropped and EOF is signalled.
struct LoopHarness {
    to_server: Option<mpsc::Sender<Vec<u8>>>,
    from_server: mpsc::Receiver<Vec<u8>>,
    task: Pin<Box<tokio::task::JoinHandle<()>>>,
    /// Set by [`LoopHarness::wait_reply`] when the loop's `JoinHandle`
    /// completed inside the `tokio::select!`: the handle's completion
    /// value has been consumed there, so [`LoopHarness::shutdown`] must
    /// never poll it again (polling a completed handle is safe but the
    /// explicit flag keeps the single-consumption contract visible).
    task_done: bool,
    deadline: tokio::time::Instant,
}

/// Start `run_token_halves` over a genuine in-memory duplex pair with a
/// fresh context from the SAME fixture (fixed non-zero sid, shared
/// execution oracle).
fn open_loop(fixture: &TokenFixture) -> LoopHarness {
    let (to_server, server_rx) = mpsc::channel(8);
    let (server_tx, from_server) = mpsc::channel(32);
    let task = tokio::spawn(run_token_halves(
        fixture.ctx(),
        ChanReader { rx: server_rx },
        ChanWriter { tx: server_tx },
        CancellationToken::new(),
        CancellationToken::new(),
    ));
    LoopHarness {
        to_server: Some(to_server),
        from_server,
        task: Box::pin(task),
        task_done: false,
        deadline: tokio::time::Instant::now() + CASE_BUDGET,
    }
}

impl LoopHarness {
    /// Feed one frame under the remaining absolute deadline.
    async fn feed(&mut self, case: &str, frame: Vec<u8>) {
        let to_server = self
            .to_server
            .as_ref()
            .expect("loop input sender still open");
        match tokio::time::timeout_at(self.deadline, to_server.send(frame)).await {
            Ok(Ok(())) => {}
            Ok(Err(e)) => panic!("{case}: feed failed: {e}"),
            Err(_) => panic!("{case}: feed exceeded the absolute deadline"),
        }
    }

    /// Await the next reply frame under the absolute deadline. Returns
    /// `None` only when the loop itself terminated (its `JoinHandle`
    /// completion is consumed here and recorded in `task_done`).
    async fn wait_reply(&mut self, case: &str) -> Option<Reply> {
        tokio::select! {
            joined = &mut self.task => {
                let _ = joined;
                self.task_done = true;
                None
            }
            _ = tokio::time::sleep_until(self.deadline) => {
                panic!("{case}: absolute deadline expired without a reply");
            }
            received = self.from_server.recv() => received.map(|f| decode_reply(&f)),
        }
    }

    /// After the expected reply/replies: a NONBLOCKING `try_recv` drain.
    /// The contracts here guarantee the reply was already written to the
    /// channel before this is called, so any frame still queued is a
    /// violation — no sleeps, no real timeouts inside assertions.
    fn assert_no_more_replies(&mut self, case: &str) {
        if let Ok(frame) = self.from_server.try_recv() {
            panic!("{case}: unexpected extra reply: {:?}", decode_reply(&frame));
        }
    }

    /// Drop the input sender (EOF) and join the loop under the remaining
    /// absolute deadline. Never repolls a handle whose completion was
    /// already consumed by [`LoopHarness::wait_reply`] (`task_done`).
    async fn shutdown(mut self, case: &str) {
        drop(self.to_server.take());
        if !self.task_done {
            let joined = tokio::time::timeout_at(self.deadline, &mut self.task).await;
            assert!(
                joined.is_ok(),
                "{case}: run_token_halves did not terminate within the watchdog"
            );
        }
    }

    /// Drain anything already queued (never awaits) so late replies after
    /// a loop exit are still visible to the caller.
    fn queued_replies(&mut self) -> Vec<Reply> {
        let mut out = Vec::new();
        while let Ok(frame) = self.from_server.try_recv() {
            out.push(decode_reply(&frame));
        }
        out
    }
}

/// Positive dispatch control on ONE loop: feed the scope-permitted
/// `DbRequest::Ping` envelope, keep the input sender alive until exactly
/// one `SuccessReply`/pong has been observed under the absolute deadline
/// and the handler executed exactly once, THEN drop the sender and join
/// the loop under the remaining deadline. Uses the same valid
/// [`TokenFixture`] (low owner floor, `created_at_ns > floor`, unexpired,
/// `TokenChannels::Ws`, `Session::for_token`).
async fn run_ping_control_case(fixture: &TokenFixture, case: &str, exec_before: usize) {
    let mut harness = open_loop(fixture);
    harness.feed(case, ping_envelope(fixture.sid)).await;
    let reply = harness.wait_reply(case).await;
    match &reply {
        Some(Reply::Success(success)) => {
            assert_eq!(success.rid, Some(7), "{case}: control rid echo mismatch");
            assert_eq!(
                success.res, b"pong",
                "{case}: control handler reply mismatch"
            );
        }
        other => panic!("{case}: valid Ping control was not dispatched: {other:?}"),
    }
    harness.assert_no_more_replies(case);
    assert_eq!(
        fixture.executions() - exec_before,
        1,
        "{case}: valid Ping control must execute the handler exactly once"
    );
    harness.shutdown(case).await;
}

fn decode_reply(frame: &[u8]) -> Reply {
    assert!(
        frame.len() >= 5,
        "reply frame shorter than 4-byte prefix + payload: len={}",
        frame.len()
    );
    let declared = usize::try_from(u32::from_be_bytes([frame[0], frame[1], frame[2], frame[3]]))
        .unwrap_or(usize::MAX);
    assert_eq!(
        declared,
        frame.len() - 4,
        "reply length prefix {} != payload {} (real encode_prereserved header)",
        declared,
        frame.len() - 4
    );
    wire_decode::<Reply>(&frame[4..])
        .unwrap_or_else(|e| panic!("reply does not decode: {e}; hex={}", hex_head(frame)))
}

/// Producer seeds for the token loop corpus: a builder-produced typed
/// query (`Batch::new` + `Query::from(..).build()` -> `try_build`)
/// wrapped in the normal `DbRequest::Execute` DTO and serialized with the
/// crate's own msgpack encoder. These Execute bodies may be scope-denied
/// after dispatch; the corpus exercises the envelope decode path.
fn execute_request() -> Vec<u8> {
    let mut batch = Batch::new();
    batch.query("t", Query::from("t").build());
    let request = batch.try_build().expect("build typed batch");
    wire_encode(&DbRequest::Execute {
        query_version: 0,
        db: "main".to_owned(),
        batch: request,
    })
    .expect("encode numeric DbRequest::Execute")
}

/// The actual dispatch-acceptance control body: a `DbRequest::Ping`, the
/// one request the WS token scope permits unconditionally, encoded with
/// the crate's own DTO encoder.
fn ping_request() -> Vec<u8> {
    wire_encode(&DbRequest::Ping).expect("encode numeric DbRequest::Ping")
}

fn envelope_seed(sid: [u8; 32]) -> Vec<u8> {
    RequestEnvelope::new(sid, Some(7), execute_request())
        .to_msgpack()
        .expect("encode request envelope")
}

/// Valid dispatch control: producer envelope carrying the scope-permitted
/// Ping body, answered by the real handler.
fn ping_envelope(sid: [u8; 32]) -> Vec<u8> {
    RequestEnvelope::new(sid, Some(7), ping_request())
        .to_msgpack()
        .expect("encode ping control envelope")
}

fn is_success(reply: Option<&Reply>) -> bool {
    matches!(reply, Some(Reply::Success(_)))
}

/// Accepted parse: producer `to_msgpack` -> decode must preserve the
/// decoded value exactly.
fn assert_envelope_roundtrip_stable(value: &RequestEnvelope, case: &str) {
    let re = value
        .to_msgpack()
        .unwrap_or_else(|e| panic!("{case}: re-encode RequestEnvelope failed: {e}"));
    let stable = RequestEnvelope::from_msgpack(&re)
        .unwrap_or_else(|e| panic!("{case}: re-encoded envelope does not decode: {e}"));
    assert_eq!(
        &stable, value,
        "{case}: to_msgpack -> decode did not preserve the accepted value"
    );
}

/// Run one hostile token-loop case on a dedicated 32 MiB watchdog
/// worker thread; the case runtime is created inside the closure. The
/// SAME fixture (its fixed non-zero sid and its execution oracle)
/// is moved into the worker, so the corpus seed built from
/// `fixture.sid` is a same-sid frame for every case and mutations
/// actually exercise envelope-to-request dispatch.
fn run_case_on_watchdog(fixture: Arc<TokenFixture>, case: String, frame: Vec<u8>, seed: Vec<u8>) {
    with_watchdog(case.clone(), move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("case runtime");
        runtime.block_on(async {
            let seed_decoded = RequestEnvelope::from_msgpack(&seed)
                .unwrap_or_else(|e| panic!("{case}: seed envelope does not decode: {e}"));
            assert_envelope_verdict(&fixture, &case, frame, &seed_decoded).await;
        });
    });
}

/// Valid control: a producer-encoded envelope carrying the scope-permitted
/// `DbRequest::Ping` body
/// is dispatched and answered with a `SuccessReply` echoing the rid, and
/// the request handler executed exactly once.
#[test]
fn control_ping_envelope_is_dispatched() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    runtime.block_on(async {
        let fixture = TokenFixture::open().await;
        run_ping_control_case(&fixture, "control ping", fixture.executions()).await;
    });
}

/// Shared per-case verdict oracle. Classification comes from the SAME
/// strict borrowed decoder the loop uses (`RequestEnvelopeView::from_msgpack`,
/// whole-input policy), and every verdict carries an asserted outcome:
/// - undecodable frame (incl. trailing bytes after a valid prefix):
///   `invalid_envelope` refusal with `rid: None` (rid untrusted on a
///   malformed outer frame), NO execution, then same-loop control once;
/// - foreign session id: immediate close, no reply, NO handler
///   execution, and a valid control on a FRESH connection of the SAME
///   fixture executes exactly once;
/// - same session id: the decoded value must differ from the seed (a
///   real byte change decoding to the seed value is a finding), the
///   frame is dispatched (success or rid-carrying typed refusal), and
///   the handler executes iff the reply is a success.
async fn assert_envelope_verdict(
    fixture: &TokenFixture,
    case: &str,
    frame: Vec<u8>,
    seed_decoded: &RequestEnvelope,
) {
    let exec_before = fixture.executions();
    // Classify with the SAME strict borrowed decoder the loop uses; the view's borrow ends here.
    let classification = match RequestEnvelopeView::from_msgpack(&frame) {
        Err(_) => Err(()),
        Ok(view) => Ok(view.session_id != &fixture.sid[..]),
    };
    match classification {
        Err(()) => {
            // Refusal pair on the SAME live loop: malformed frame first,
            // then the valid Ping control; the input sender is kept alive
            // until BOTH replies are observed, only then EOF/join.
            let case_ctrl = format!("{case} (refusal pair)");
            let mut harness = open_loop(fixture);
            harness.feed(case, frame).await;
            let refusal = harness.wait_reply(case).await;
            match refusal {
                Some(Reply::Error(ErrorMirror { rid, error })) => {
                    assert_eq!(rid, None, "{case}: malformed frame: no trusted rid");
                    assert_eq!(error, "invalid_envelope", "{case}: wrong refusal");
                }
                other => panic!("{case}: expected invalid_envelope refusal: {other:?}"),
            }
            assert_eq!(
                fixture.executions() - exec_before,
                0,
                "{case}: refusal executed the request handler"
            );
            harness.feed(case, ping_envelope(fixture.sid)).await;
            let ctrl = harness.wait_reply(case).await;
            assert!(
                is_success(ctrl.as_ref()),
                "{case}: valid control after refusal was not dispatched: {ctrl:?}"
            );
            assert_eq!(
                fixture.executions() - exec_before,
                1,
                "{case}: refusal + control must execute the handler exactly once"
            );
            // Exactly two replies were consumed above (refusal + control
            // verdicts); a nonblocking drain must observe nothing else.
            harness.assert_no_more_replies(&case_ctrl);
            harness.shutdown(&case_ctrl).await;
        }
        Ok(true) => {
            let value = RequestEnvelope::from_msgpack(&frame)
                .expect("strict-accepted frame not owned-decodable");
            assert_ne!(
                &value, seed_decoded,
                "{case}: accepted decode equals the seed value (ignored byte)"
            );
            assert_envelope_roundtrip_stable(&value, case);
            // Keep the input sender alive and observe: the loop must close
            // on its own with no reply and no handler execution; only then
            // drop/EOF and join.
            let case_close = format!("{case} (foreign-sid close)");
            let mut harness = open_loop(fixture);
            harness.feed(case, frame).await;
            let observed = harness.wait_reply(case).await;
            let late = harness.queued_replies();
            assert!(
                observed.is_none() && late.is_empty(),
                "{case}: foreign-sid frame produced replies {observed:?} {late:?}"
            );
            assert_eq!(
                fixture.executions() - exec_before,
                0,
                "{case}: foreign-sid refusal executed the request handler"
            );
            harness.shutdown(&case_close).await;
            // Fresh-loop Ping control on the SAME fixture, fully observed.
            run_ping_control_case(
                fixture,
                &format!("{case} (fresh control)"),
                fixture.executions(),
            )
            .await;
        }
        Ok(false) => {
            let value = RequestEnvelope::from_msgpack(&frame)
                .expect("strict-accepted frame not owned-decodable");
            assert_ne!(
                &value, seed_decoded,
                "{case}: accepted decode equals the seed value (ignored byte)"
            );
            assert_envelope_roundtrip_stable(&value, case);
            // Sender stays alive until the single verdict reply is observed.
            let case_run = format!("{case} (dispatch)");
            let mut harness = open_loop(fixture);
            harness.feed(case, frame).await;
            let reply = harness.wait_reply(case).await;
            let late = harness.queued_replies();
            assert!(
                late.is_empty(),
                "{case}: unexpected extra replies after dispatch verdict: {late:?}"
            );
            let exec_delta = fixture.executions() - exec_before;
            match reply {
                Some(Reply::Success(_)) => {
                    assert_eq!(
                        exec_delta, 1,
                        "{case}: successful reply without exactly one handler execution"
                    );
                }
                // Typed dispatch refusals downstream of the envelope
                // decode carry the frame's own rid and execute nothing.
                Some(Reply::Error(ErrorMirror { rid, .. })) if rid == value.request_id => {
                    assert_eq!(
                        exec_delta, 0,
                        "{case}: typed refusal executed the request handler"
                    );
                }
                other => {
                    panic!("{case}: decodable same-sid frame was not dispatched: {other:?}")
                }
            }
            harness.shutdown(&case_run).await;
        }
    }
}

/// An envelope whose session id is not this loop's session closes the
/// connection with no reply and no handler execution; a valid control on
/// a fresh connection of the SAME fixture executes exactly once. The
/// producer seed carries the fixture's fixed non-zero session id (never a zero
/// sid), so the mutated foreign-sid frame is the only wrong-sid input.
#[test]
fn wrong_session_id_closes_without_dispatch() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    runtime.block_on(async {
        let fixture = Arc::new(TokenFixture::open().await);
        let seed = envelope_seed(fixture.sid);
        let frame = envelope_seed([9u8; 32]);
        let case = format!("wrong session id; input={}", hex_head(&frame));
        run_case_on_watchdog(fixture, case, frame, seed);
    });
}

/// Every single-byte replacement of the producer envelope gets the
/// shared asserted verdict; a decode equal to the seed after a real byte
/// change is a finding. The corpus is built against the fixture's REAL
/// session id inside one runtime, then each case runs on its own
/// watchdog worker reusing that same fixture.
#[test]
fn replacement_matrix_typed_verdicts() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    runtime.block_on(async {
        let fixture = Arc::new(TokenFixture::open().await);
        let seed = envelope_seed(fixture.sid);
        for (offset, byte, frame) in replacement_triples(&seed) {
            let case = format!(
                "token envelope replace offset={offset} byte={byte:#04X}; input={}",
                hex_head(&frame)
            );
            run_case_on_watchdog(Arc::clone(&fixture), case, frame, seed.clone());
        }
    });
}

/// EOF mid-exchange: the reader error surfaces as a typed connection
/// close; the loop terminates cleanly (no panic, no partial dispatch).
#[test]
fn eof_mid_exchange_closes_cleanly() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    runtime.block_on(async {
        let fixture = TokenFixture::open().await;
        let frame = envelope_seed(fixture.sid);
        let (to_server, server_rx) = mpsc::channel(8);
        let (server_tx, _from_server) = mpsc::channel(8);
        let task = tokio::spawn(run_token_halves(
            fixture.ctx(),
            ChanReader { rx: server_rx },
            ChanWriter { tx: server_tx },
            CancellationToken::new(),
            CancellationToken::new(),
        ));
        to_server.send(frame).await.expect("feed frame");
        drop(to_server);
        let done = tokio::time::timeout(CASE_BUDGET, task)
            .await
            .map(|joined| joined.is_ok())
            .unwrap_or(false);
        assert!(done, "EOF mid-exchange: loop did not terminate");
    });
}

/// The typed refusal payload is exactly the loop's own `ErrorReply`
/// producer shape: `ErrorReply` derives only `Serialize`, so its
/// `to_vec_named` bytes are decoded through the same reply mirror that
/// [`decode_reply`] uses, and an actual loop refusal must match it.
#[test]
fn invalid_envelope_payload_is_the_producer_error_reply() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    runtime.block_on(async {
        let expected = rmp_serde::to_vec_named(&ErrorReply {
            rid: None,
            error: "invalid_envelope",
        })
        .expect("encode ErrorReply");
        // `ErrorReply` is Serialize-only, so its producer bytes are
        // decoded through the same `ErrorMirror` the reply watcher uses.
        let producer: ErrorMirror = rmp_serde::from_slice(&expected)
            .expect("producer ErrorReply bytes decode through the reply mirror");
        assert_eq!(producer.rid, None);
        assert_eq!(producer.error, "invalid_envelope");
        // The loop's own refusal for an undecodable frame must carry the
        // same producer shape (same rid and error code). The input sender
        // stays alive until the refusal is observed.
        let fixture = TokenFixture::open().await;
        let case = "error reply shape";
        let mut harness = open_loop(&fixture);
        harness.feed(case, vec![0xFF; 8]).await;
        let actual = harness.wait_reply(case).await;
        match actual {
            Some(Reply::Error(reply)) => {
                assert_eq!(reply.rid, producer.rid, "refusal rid mismatch");
                assert_eq!(reply.error, producer.error, "refusal error code mismatch");
            }
            other => panic!("no invalid_envelope refusal observed: {other:?}"),
        }
        harness.shutdown(case).await;
        // Producer re-encoding is byte-stable.
        let re_encoded = rmp_serde::to_vec_named(&ErrorReply {
            rid: producer.rid,
            error: producer.error.as_str(),
        })
        .expect("re-encode ErrorReply");
        assert_eq!(re_encoded, expected, "ErrorReply re-encoding is not stable");
    });
}

/// Control for the fixture's declared-length inflater against the
/// producer envelope. The bin header offset is derived ONLY via
/// [`locate_bin_field`]: the returned span must be the REAL bin header of
/// the named field (marker + declared length) whose payload is the
/// expected value bytes. A same-length rewrite must be byte-identical and
/// decode to the same value; a changed declared length must be observed
/// by the consumer's decoder (refusal), because the payload is shorter
/// than declared and the map stream misaligns.
#[test]
fn inflate_bin_declared_len_sid_control_matches_real_header() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    runtime.block_on(async {
        let fixture = TokenFixture::open().await;
        let frame = envelope_seed(fixture.sid);
        let (field_start, body_start) = locate_bin_field(&frame, "sid")
            .unwrap_or_else(|| panic!("sid bin header not found in producer envelope"));
        // The span is the real fixbin header: 0xC4 + len 32, payload is
        // the fixture's actual sid.
        assert_eq!(
            frame[field_start], 0xC4,
            "locator span is not a fixbin header for sid"
        );
        assert_eq!(
            usize::from(frame[field_start + 1]),
            32,
            "sid declared length is not 32"
        );
        assert_eq!(
            &frame[body_start..body_start + 32],
            &fixture.sid[..],
            "locator body does not hold the fixture sid"
        );
        // Same-length rewrite: no byte changes, decode preserves value.
        let same = inflate_bin_declared_len(&frame, "sid", 32)
            .unwrap_or_else(|| panic!("same-length sid rewrite failed"));
        assert_eq!(same, frame, "same-length rewrite changed the frame");
        let decoded = RequestEnvelope::from_msgpack(&same)
            .unwrap_or_else(|e| panic!("same-length rewrite does not decode: {e}"));
        assert_eq!(
            decoded.session_id, fixture.sid,
            "same-length rewrite decoded to a different sid"
        );
        // Changed declared length (shorter than payload): the decoder must
        // refuse — this is the same observation the loop surfaces as
        // `invalid_envelope`.
        let shorter = inflate_bin_declared_len(&frame, "sid", 16)
            .unwrap_or_else(|| panic!("shorter sid rewrite failed"));
        assert!(
            RequestEnvelope::from_msgpack(&shorter).is_err(),
            "declared sid len=16 over 32 payload bytes was accepted by the decoder"
        );
    });
}

/// The same control for the `req` bin field, with the payload length
/// read from the REAL header the locator returned (never computed from
/// elsewhere in the frame).
#[test]
fn inflate_bin_declared_len_req_control_matches_real_header() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    runtime.block_on(async {
        let fixture = TokenFixture::open().await;
        let frame = envelope_seed(fixture.sid);
        let (field_start, body_start) = locate_bin_field(&frame, "req")
            .unwrap_or_else(|| panic!("req bin header not found in producer envelope"));
        assert_eq!(
            frame[field_start], 0xC5,
            "locator span is not a bin16 header for req"
        );
        assert_eq!(body_start - field_start, 3, "bin16 header is 3 bytes");
        let payload_len = usize::from(u16::from_be_bytes([
            frame[field_start + 1],
            frame[field_start + 2],
        ]));
        assert!(
            body_start + payload_len <= frame.len(),
            "req declared payload exceeds the frame"
        );
        let expected_req = execute_request();
        assert_eq!(
            &frame[body_start..body_start + payload_len],
            expected_req.as_slice(),
            "locator body does not hold the encoded DbRequest::Execute body"
        );
        // Same-length rewrite decodes to the same request bytes.
        let same =
            inflate_bin_declared_len(&frame, "req", u64::try_from(payload_len).expect("req len"))
                .unwrap_or_else(|| panic!("same-length req rewrite failed"));
        assert_eq!(same, frame, "same-length rewrite changed the frame");
        let decoded = RequestEnvelope::from_msgpack(&same)
            .unwrap_or_else(|e| panic!("same-length rewrite does not decode: {e}"));
        assert_eq!(decoded.req, expected_req, "rewrite changed the req bytes");
        // `req` ends the frame: a shorter declared length would leave a
        // trailing byte the decoder does not check (red oracle below), so
        // the control overruns the frame instead.
        let longer = inflate_bin_declared_len(
            &frame,
            "req",
            u64::try_from(payload_len).expect("req len fits u64") + 1,
        )
        .unwrap_or_else(|| panic!("longer req rewrite failed"));
        assert!(
            RequestEnvelope::from_msgpack(&longer).is_err(),
            "declared req len={} with a {}-byte payload was accepted by the decoder",
            payload_len + 1,
            payload_len
        );
    });
}

/// A valid scope-permitted `DbRequest::Ping` envelope with one appended
/// trailing byte on the OUTER request-envelope frame must be refused as
/// `invalid_envelope` with zero handler executions. The seed is the
/// scope-permitted Ping envelope so any acceptance is isolated from
/// token-scope denial: if the trailing byte were accepted and dispatched,
/// the handler would run and a successful `pong` reply would appear.
#[test]
fn appended_trailing_byte_on_envelope_frame_is_refused_as_invalid_envelope() {
    let case = "appended trailing byte".to_owned();
    with_watchdog(case.clone(), move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("case runtime");
        runtime.block_on(async {
            let fixture = TokenFixture::open().await;
            // Scope-permitted Ping seed: any outer-frame acceptance leads
            // to a dispatched Ping, so a `SuccessReply`/pong is unambiguous
            // real acceptance evidence (never a token-scope denial).
            let mut frame = ping_envelope(fixture.sid);
            frame.push(0xFF);
            let case = format!("appended trailing byte; input={}", hex_head(&frame));
            let exec_before = fixture.executions();
            // Same valid fixture, one appended byte on the OUTER
            // RequestEnvelope frame. The input sender is kept alive (no
            // premature EOF) and the expected typed refusal is awaited
            // under the absolute deadline; if the byte is instead
            // accepted and the Ping dispatched as `SuccessReply`, this
            // red assertion fails with the REAL evidence below.
            let mut harness = open_loop(&fixture);
            harness.feed(&case, frame).await;
            match harness.wait_reply(&case).await {
                Some(Reply::Error(ErrorMirror { rid, error })) => {
                    assert_eq!(error, "invalid_envelope", "{case}: wrong refusal");
                    assert_eq!(rid, None, "{case}: malformed frame: no trusted rid");
                    assert_eq!(
                        fixture.executions() - exec_before,
                        0,
                        "{case}: refusal executed the handler"
                    );
                }
                other => {
                    panic!("{case}: trailing byte after the envelope was not refused: {other:?}")
                }
            }
            harness.shutdown(&case).await;
        });
    });
}

/// INNER strictness: a valid OUTER envelope whose `req` is the producer
/// `DbRequest::Ping` bytes plus ONE appended MessagePack nil byte must be
/// refused as `invalid_request` PRESERVING rid Some(7), ZERO executions,
/// then the same loop dispatches valid Ping (ignoring nil would pong).
#[test]
fn inner_req_trailing_byte_is_invalid_request_with_rid() {
    let case = "inner req trailing byte".to_owned();
    with_watchdog(case.clone(), move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("case runtime");
        runtime.block_on(async {
            let fixture = TokenFixture::open().await;
            let mut req = ping_request();
            req.push(0xC0); // one MessagePack nil byte appended to req ONLY
            let frame = RequestEnvelope::new(fixture.sid, Some(7), req)
                .to_msgpack()
                .expect("encode outer envelope");
            RequestEnvelopeView::from_msgpack(&frame).expect("outer envelope strictly valid");
            let exec_before = fixture.executions();
            let mut harness = open_loop(&fixture);
            harness.feed(&case, frame).await;
            match harness.wait_reply(&case).await {
                Some(Reply::Error(ErrorMirror { rid, error })) => {
                    assert_eq!(rid, Some(7), "{case}: trusted rid not preserved");
                    assert_eq!(error, "invalid_request", "{case}: wrong refusal");
                }
                other => panic!("{case}: inner trailing byte not refused: {other:?}"),
            }
            harness.assert_no_more_replies(&case);
            assert_eq!(
                fixture.executions() - exec_before,
                0,
                "{case}: refusal ran handler"
            );
            harness.feed(&case, ping_envelope(fixture.sid)).await;
            let ctrl = harness.wait_reply(&case).await;
            assert!(
                is_success(ctrl.as_ref()),
                "{case}: no control dispatch: {ctrl:?}"
            );
            assert_eq!(
                fixture.executions() - exec_before,
                1,
                "{case}: control ran once"
            );
            harness.assert_no_more_replies(&case);
            harness.shutdown(&case).await;
        });
    });
}
