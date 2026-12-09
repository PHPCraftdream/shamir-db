//! Shared dispatch hostile-input fixture: a real [`ConnectionContext`]
//! over a temporary fjall user directory, a genuine in-memory duplex
//! [`Framer`], producer-seed helpers, the xorshift corpus PRNG and the
//! per-case watchdog.
//!
//! Every seed byte comes from this crate's own producers
//! (`rmp_serde::to_vec_named` over `crate::connection::wire` DTOs); no
//! hand-typed wire bytes. MessagePack declared-length inflation rewrites
//! the REAL bin header found by parsing the produced frame (marker byte
//! included), never a computed offset.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use shamir_connect::common::crypto::Ed25519Keypair;
use shamir_connect::common::kdf_params::KdfParams;
use shamir_connect::common::scram::DerivedKeys;
use shamir_connect::common::time::UnixNanos;
use shamir_connect::common::types::{BindingMode, ProtocolVersion, TransportKind};
use shamir_connect::server::admin::UserDirectory;
use shamir_connect::server::audit_chain::{AuditAppender, AuditChain, AuditChainWriter};
use shamir_connect::server::conn_services::ConnectionServices;
use shamir_connect::server::dispatch::{HandlerFuture, RequestHandler};
use shamir_connect::server::lockout::{subnet_of, InMemoryLockoutStore};
use shamir_connect::server::rate_limit::InMemoryRateLimiter;
use shamir_connect::server::resume::{InMemoryConsumedCounters, ResumeConfig};
use shamir_connect::server::rotation::ServerIdentityState;
use shamir_connect::server::session::{Session, SessionStore};
use shamir_connect::server::user_record::UserRecord;
use zeroize::Zeroizing;

use crate::connection::wire::{AuthInit, ResumeInit};
use crate::connection::{ConnTasks, ConnectionContext};
use crate::framer::{Framer, FramerError};
use crate::meta_port::{BootstrapMeta, BootstrapTokenSnapshot};
use crate::user_directory::FjallUserDirectory;

/// Per-case watchdog budget (all corpora are bounded small vectors).
pub(crate) const CASE_BUDGET: Duration = Duration::from_secs(2);
/// Mandated single-byte replacement set.
pub(crate) const REPLACE_BYTES: [u8; 4] = [0x00, 0xFF, 0x7F, 0x80];
/// Panic-context hex dumps are capped at this many bytes.
pub(crate) const HEX_DUMP_LIMIT: usize = 128;
/// Listener-pinned binding mode for every fixture connection.
pub(crate) const FIXTURE_BINDING: BindingMode = BindingMode::TlsNoExport;
/// Channel binding exporter for every fixture connection.
pub(crate) const FIXTURE_EXPORTER: [u8; 32] = [7u8; 32];
/// Resumption ticket key of the fixture resume config.
pub(crate) const TICKET_KEY: [u8; 32] = [42u8; 32];
/// Per-user Argon2id salt of the fixture user record — shared by
/// [`FixtureCores::open`] and [`FixtureCores::open_with_stored_key`].
pub(crate) const FIXTURE_SALT: [u8; 16] = [0xa1u8; 16];
/// Known password whose SCRAM `DerivedKeys` derivation (Argon2id over
/// [`FIXTURE_SALT`] with `KdfParams::DEFAULT`) matches the user record
/// installed by [`FixtureCores::open_with_stored_key`].
pub(crate) const FIXTURE_PASSWORD: &str = "fixture-alice-password";

/// Fixed-seed xorshift64* PRNG (deterministic; std only).
pub(crate) struct XorShift(u64);

impl XorShift {
    pub(crate) fn new(seed: u64) -> Self {
        Self(seed)
    }

    pub(crate) fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    pub(crate) fn next_byte(&mut self) -> u8 {
        // Bits 24..32 of the generator output (the byte the fixture
        // PRNG has always selected), taken without a narrowing cast.
        self.next_u64().to_le_bytes()[3]
    }
}

/// Hex dump of at most [`HEX_DUMP_LIMIT`] bytes for panic context.
pub(crate) fn hex_head(frame: &[u8]) -> String {
    let take = frame.len().min(HEX_DUMP_LIMIT);
    let mut out = String::with_capacity(take * 2);
    for b in &frame[..take] {
        out.push_str(&format!("{b:02X}"));
    }
    if frame.len() > take {
        out.push_str("...");
    }
    out
}

/// Run `f` on a dedicated 32 MiB worker thread under [`CASE_BUDGET`].
/// On expiry the worker is intentionally leaked and the case fails with
/// its name. A thread watchdog cannot preempt a CPU-only loop that never
/// awaits; it only detects a missing completion signal.
pub(crate) fn with_watchdog<R, F>(case: String, f: F) -> R
where
    F: FnOnce() -> R + Send + 'static,
    R: Send + 'static,
{
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    let handle = std::thread::Builder::new()
        .name("dispatch-hostile-case".to_owned())
        .stack_size(32 * 1024 * 1024)
        .spawn(move || {
            let r = f();
            let _ = tx.send(());
            r
        })
        .expect("spawn dispatch hostile-input worker");
    match rx.recv_timeout(CASE_BUDGET) {
        Ok(()) => match handle.join() {
            Ok(r) => r,
            Err(payload) => std::panic::resume_unwind(payload),
        },
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
            panic!("watchdog: case {case} exceeded 2s; worker intentionally leaked");
        }
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => match handle.join() {
            Ok(r) => r,
            Err(payload) => std::panic::resume_unwind(payload),
        },
    }
}

/// Read-only audit appender recording event names for state assertions.
#[derive(Default)]
pub(crate) struct RecordingAppender {
    events: Mutex<Vec<String>>,
}

impl RecordingAppender {
    pub(crate) fn event_names(&self) -> Vec<String> {
        self.events.lock().unwrap().clone()
    }
}

impl AuditAppender for RecordingAppender {
    fn append_entry(
        &self,
        entry: &shamir_connect::server::audit_chain::AuditEntry,
    ) -> std::result::Result<(), std::io::Error> {
        self.events.lock().unwrap().push(entry.event.clone());
        Ok(())
    }

    fn checkpoint(
        &self,
        _next_seq: u64,
        _prev_hmac: &[u8; 32],
    ) -> std::result::Result<(), std::io::Error> {
        Ok(())
    }
}

/// Bootstrap-meta stub: no outstanding bootstrap token, stable clock.
struct NoBootstrapMeta;

impl BootstrapMeta for NoBootstrapMeta {
    fn read_bootstrap_token_state(
        &self,
        _now_ns: u64,
    ) -> Result<BootstrapTokenSnapshot, crate::meta_port::MetaError> {
        Ok(BootstrapTokenSnapshot {
            active: false,
            username: None,
            expired: false,
        })
    }

    fn bootstrap_token_active(&self) -> bool {
        false
    }

    fn bootstrap_username(&self) -> Option<String> {
        None
    }

    fn bootstrap_token_path(&self) -> Option<std::path::PathBuf> {
        None
    }

    fn set_bootstrap_token(
        &self,
        _username: &str,
        _token_hash: [u8; 32],
        _expires_at_ns: u64,
        _token_path: std::path::PathBuf,
    ) -> Result<(), crate::meta_port::MetaError> {
        Ok(())
    }

    fn consume_bootstrap_token(&self) -> Result<(), crate::meta_port::MetaError> {
        Ok(())
    }

    fn rotate_bootstrap_credential_to_random<'a>(
        &self,
        _user_dir: &'a FjallUserDirectory,
        _username: &'a str,
        _kdf: shamir_connect::common::kdf_params::KdfParams,
        _now_ns: u64,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), String>> + Send + 'a>> {
        Box::pin(async { Ok(()) })
    }
}

/// Request-handler stub: no dispatch ever reaches it in these tests.
struct NoopHandler;

impl RequestHandler for NoopHandler {
    fn handle<'a>(
        &'a self,
        _session: &'a Session,
        _req: &'a [u8],
        _conn: &'a ConnectionServices,
    ) -> HandlerFuture<'a> {
        Box::pin(async { Ok(Vec::new()) })
    }
}

/// Long-lived fixture cores shared across cases: one fjall directory per
/// instance (opened exactly once; never opened twice concurrently).
pub(crate) struct FixtureCores {
    _dir: tempfile::TempDir,
    pub(crate) user_dir: Arc<FjallUserDirectory>,
    pub(crate) user_id: [u8; 16],
    pub(crate) session_store: Arc<SessionStore>,
    pub(crate) identity: Arc<ServerIdentityState>,
    pub(crate) keypair: Ed25519Keypair,
    pub(crate) secrets: Arc<shamir_connect::server::config::ServerSecrets>,
    pub(crate) audit: Arc<AuditChainWriter>,
    pub(crate) appender: Arc<RecordingAppender>,
    pub(crate) resume_config: Arc<ResumeConfig>,
    pub(crate) counters: Arc<InMemoryConsumedCounters>,
}

/// Fixture user record (shared by `open` and `open_with_stored_key`):
/// the existing salt / server_key / KDF choices, parameterised only over
/// the stored key.
fn alice_record(stored_key: shamir_connect::common::crypto::StoredKey) -> UserRecord {
    UserRecord {
        salt: FIXTURE_SALT,
        stored_key,
        server_key: Zeroizing::new([0u8; 32]),
        kdf_params: KdfParams::DEFAULT,
        tickets_invalid_before_ns: 0,
    }
}

impl FixtureCores {
    /// Open one fjall directory and register the fixture user `alice`.
    pub(crate) fn open() -> Self {
        Self::open_with_record(alice_record(shamir_connect::common::crypto::StoredKey(
            [0xc3u8; 32],
        )))
    }

    /// Like [`Self::open`], but the fixture user's `stored_key` is the
    /// REAL SCRAM derivation of [`FIXTURE_PASSWORD`] under
    /// [`FIXTURE_SALT`] and `KdfParams::DEFAULT` (one Argon2id pass), so
    /// a test can build a cryptographically valid `client_proof` for the
    /// challenge this directory issues. Returns the derived key set.
    /// Default `open()` semantics are unchanged.
    pub(crate) fn open_with_stored_key() -> (Self, DerivedKeys) {
        let derived = DerivedKeys::derive(
            FIXTURE_PASSWORD.as_bytes(),
            &FIXTURE_SALT,
            &KdfParams::DEFAULT,
        )
        .expect("derive fixture stored key");
        (
            Self::open_with_record(alice_record(derived.stored_key)),
            derived,
        )
    }

    /// Shared core construction over a fixed user record (the existing
    /// `open()` body, unchanged).
    fn open_with_record(record: UserRecord) -> Self {
        let dir = tempfile::TempDir::new().expect("fixture tempdir");
        let user_dir = Arc::new(
            FjallUserDirectory::open(dir.path().join("users")).expect("open fixture directory"),
        );
        let user_id = user_dir
            .insert("alice".to_owned(), record)
            .expect("insert fixture user");
        let appender = Arc::new(RecordingAppender::default());
        let audit = Arc::new(AuditChainWriter::new(
            AuditChain::new([0xbd; 32]),
            Arc::clone(&appender) as Arc<dyn AuditAppender>,
        ));
        Self {
            user_id,
            user_dir,
            session_store: Arc::new(SessionStore::new()),
            identity: Arc::new(ServerIdentityState::from_material(&[13; 32], None, None, 0)),
            keypair: Ed25519Keypair::from_seed(&[13; 32]),
            secrets: Arc::new(shamir_connect::server::config::ServerSecrets {
                server_secret: [7; 32],
                lockout_secret: [8; 32],
            }),
            audit,
            appender,
            resume_config: Arc::new(ResumeConfig::new(TICKET_KEY, None, false, false)),
            counters: Arc::new(InMemoryConsumedCounters::new()),
            _dir: dir,
        }
    }

    /// Fresh `ConnectionContext` with a clean rate limiter and lockout
    /// (the shared cores are reused without reopening the directory).
    pub(crate) fn connection(&self) -> Arc<ConnectionContext> {
        let now = UnixNanos::try_now().expect("fixture clock").as_u64();
        ConnectionContext::new(
            Arc::clone(&self.identity),
            self.keypair.clone(),
            Arc::clone(&self.secrets),
            KdfParams::DEFAULT,
            Arc::clone(&self.session_store),
            Arc::clone(&self.user_dir),
            Arc::new(InMemoryLockoutStore::new()),
            Arc::new(InMemoryRateLimiter::new(now)),
            Arc::new(shamir_connect::server::argon2_semaphore::Argon2Semaphore::with_capacity(2)),
            Arc::clone(&self.audit),
            Arc::clone(&self.resume_config),
            Arc::<InMemoryConsumedCounters>::clone(&self.counters),
            Arc::new(NoopHandler),
            FIXTURE_BINDING,
            TransportKind::Tcp,
            None,
            Duration::from_secs(5),
            Duration::from_secs(60),
            4,
            Arc::new(NoBootstrapMeta),
            ConnTasks::new(tokio_util::sync::CancellationToken::new()),
        )
    }
}

/// Client-side half of the in-memory duplex: feed frames to the server,
/// read frames back, observe terminal close.
pub(crate) struct PeerHandle {
    to_server: Option<tokio::sync::mpsc::Sender<Vec<u8>>>,
    from_server: tokio::sync::mpsc::Receiver<Vec<u8>>,
    closed: Arc<AtomicBool>,
}

impl PeerHandle {
    pub(crate) fn send_frame(&self, frame: Vec<u8>, case: &str) {
        self.to_server
            .as_ref()
            .expect("peer inbound already closed")
            .try_send(frame)
            .unwrap_or_else(|e| panic!("{case}: peer feed failed: {e}"));
    }

    pub(crate) fn close_inbound(&mut self) {
        self.to_server.take();
    }

    /// Buffered frame without waiting; `Err` when the channel is empty.
    pub(crate) fn try_recv_frame(
        &mut self,
    ) -> Result<Vec<u8>, tokio::sync::mpsc::error::TryRecvError> {
        self.from_server.try_recv()
    }

    /// Await the next server frame; panics with `case` context when the
    /// server side closes without writing one.
    pub(crate) async fn recv_frame(&mut self, case: &str) -> Vec<u8> {
        self.from_server
            .recv()
            .await
            .unwrap_or_else(|| panic!("{case}: server closed without writing a frame"))
    }

    pub(crate) fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }
}

/// Server-side half implementing [`Framer`] over the duplex channels.
pub(crate) struct PeerFramer {
    inbound: tokio::sync::mpsc::Receiver<Vec<u8>>,
    outbound: tokio::sync::mpsc::Sender<Vec<u8>>,
    closed: Arc<AtomicBool>,
}

/// Build a genuine in-memory duplex pair (server framer, client handle).
pub(crate) fn duplex() -> (PeerFramer, PeerHandle) {
    let (to_server, inbound) = tokio::sync::mpsc::channel(8);
    let (outbound, from_server) = tokio::sync::mpsc::channel(16);
    let closed = Arc::new(AtomicBool::new(false));
    let framer = PeerFramer {
        inbound,
        outbound,
        closed: Arc::clone(&closed),
    };
    let peer = PeerHandle {
        to_server: Some(to_server),
        from_server,
        closed,
    };
    (framer, peer)
}

impl Framer for PeerFramer {
    type Reader = PeerReader;
    type Writer = PeerWriter;

    async fn read_frame_into(&mut self, max: usize, buf: &mut Vec<u8>) -> Result<(), FramerError> {
        match self.inbound.recv().await {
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

    async fn write_frame_into(
        &mut self,
        payload: &[u8],
        _scratch: &mut Vec<u8>,
    ) -> Result<(), FramerError> {
        self.outbound
            .send(payload.to_vec())
            .await
            .map_err(|_| FramerError::Io("peer reader dropped".to_owned()))
    }

    async fn shutdown(&mut self) {
        self.closed.store(true, Ordering::Release);
    }

    fn split(self) -> (Self::Reader, Self::Writer) {
        (
            PeerReader {
                inbound: self.inbound,
            },
            PeerWriter {
                outbound: self.outbound,
                closed: self.closed,
            },
        )
    }
}

/// Read half of [`PeerFramer`] (post-auth duplex would use it).
pub(crate) struct PeerReader {
    inbound: tokio::sync::mpsc::Receiver<Vec<u8>>,
}

impl crate::framer::FrameReader for PeerReader {
    async fn read_frame_into(&mut self, _max: usize, buf: &mut Vec<u8>) -> Result<(), FramerError> {
        match self.inbound.recv().await {
            Some(frame) => {
                buf.extend_from_slice(&frame);
                Ok(())
            }
            None => Err(FramerError::PeerClose),
        }
    }
}

/// Write half of [`PeerFramer`].
pub(crate) struct PeerWriter {
    outbound: tokio::sync::mpsc::Sender<Vec<u8>>,
    closed: Arc<AtomicBool>,
}

impl crate::framer::FrameWriter for PeerWriter {
    async fn write_frame_into(
        &mut self,
        payload: &[u8],
        _scratch: &mut Vec<u8>,
    ) -> Result<(), FramerError> {
        self.outbound
            .send(payload.to_vec())
            .await
            .map_err(|_| FramerError::Io("peer reader dropped".to_owned()))
    }

    async fn shutdown(&mut self) {
        self.closed.store(true, Ordering::Release);
    }
}

/// Producer seed frames for the dispatch tests (canonical encoders).
pub(crate) fn auth_init_seed(user: &str) -> Vec<u8> {
    rmp_serde::to_vec_named(&AuthInit {
        user: user.to_owned(),
        client_nonce: vec![7u8; 32],
        binding_mode: FIXTURE_BINDING.as_u8(),
        version: ProtocolVersion::V1.as_u8(),
    })
    .expect("encode AuthInit seed")
}

pub(crate) fn resume_init_seed(ticket: Vec<u8>) -> Vec<u8> {
    rmp_serde::to_vec_named(&ResumeInit {
        ticket,
        client_nonce: vec![7u8; 32],
        binding_mode: FIXTURE_BINDING.as_u8(),
    })
    .expect("encode ResumeInit seed")
}

/// Local reference classification mirroring the production predicates of
/// `run_handshake` (decode, version, nonce length, username, binding
/// mode). Used ONLY to classify expected dispatch behaviour, never as the
/// oracle itself. Binding mode mirrors the production PRE-ARGON2ID POLICY
/// CHECK (`shamir-connect/src/server/auth/handshake.rs`): the claimed
/// mode must equal the LISTENER's exact policy (`FIXTURE_BINDING`), not
/// merely be a recognized enum value.
pub(crate) fn auth_init_enters_handshake(frame: &[u8]) -> bool {
    match rmp_serde::from_slice::<AuthInit>(frame) {
        Ok(init) => {
            init.client_nonce.len() == 32
                && shamir_connect::common::username::NormalizedUsername::from_raw(&init.user)
                    .is_ok()
                && init.binding_mode == FIXTURE_BINDING.as_u8()
                && crate::version::check_handshake_proto(init.version).is_ok()
        }
        Err(_) => false,
    }
}

/// Local reference classification mirroring the production predicates of
/// `run_resume` (decode, nonce length, binding mode).
pub(crate) fn resume_init_decoded(frame: &[u8]) -> Option<ResumeInit> {
    rmp_serde::from_slice::<ResumeInit>(frame).ok()
}

/// Every single-byte replacement from [`REPLACE_BYTES`] that changes the
/// byte, as `(offset, byte, frame)` triples.
pub(crate) fn replacement_triples(seed: &[u8]) -> Vec<(usize, u8, Vec<u8>)> {
    let mut out = Vec::new();
    for pos in 0..seed.len() {
        for &b in REPLACE_BYTES.iter() {
            if seed[pos] == b {
                continue;
            }
            let mut frame = seed.to_vec();
            frame[pos] = b;
            out.push((pos, b, frame));
        }
    }
    out
}

/// Every proper prefix of `seed`, empty prefix included.
pub(crate) fn proper_prefixes(seed: &[u8]) -> Vec<Vec<u8>> {
    (0..seed.len()).map(|cut| seed[..cut].to_vec()).collect()
}

/// `n` pseudo-random full byte strings of `len` bytes from a fixed seed.
pub(crate) fn random_frames(len: usize, n: usize, rng_seed: u64) -> Vec<Vec<u8>> {
    let mut rng = XorShift::new(rng_seed);
    (0..n)
        .map(|_| (0..len).map(|_| rng.next_byte()).collect::<Vec<u8>>())
        .collect()
}

/// Nesting bomb: one fixarray marker repeated `depth` times plus a leaf.
pub(crate) fn nesting_bomb(depth: usize) -> Vec<u8> {
    std::iter::repeat_n(0x91u8, depth).chain([0x01u8]).collect()
}

/// MessagePack walk primitives shared by the declared-length inflater.
mod mp {
    pub(crate) fn read_u8(buf: &[u8], pos: usize) -> Option<(u8, usize)> {
        buf.get(pos).map(|&b| (b, pos + 1))
    }

    pub(crate) fn read_width(buf: &[u8], pos: usize, width: usize) -> Option<usize> {
        if pos + width > buf.len() {
            return None;
        }
        let mut v: usize = 0;
        for i in 0..width {
            v = (v << 8) | usize::from(buf[pos + i]);
        }
        Some(v)
    }

    /// Byte length of the value starting at `pos`; `None` on any format
    /// this fixture does not need to walk past (seeds contain only maps,
    /// strings, bin fields and small ints).
    pub(crate) fn value_len(buf: &[u8], pos: usize) -> Option<usize> {
        let (marker, after) = read_u8(buf, pos)?;
        match marker {
            0x00..=0x7F | 0xE0..=0xFF | 0xC0..=0xC3 => Some(after - pos),
            0xCC => Some(1 + read_width(buf, after, 1)?),
            0xCD => Some(1 + read_width(buf, after, 2)?),
            0xCE => Some(1 + read_width(buf, after, 4)?),
            0xCF => Some(1 + read_width(buf, after, 8)?),
            0xD0..=0xD3 => Some(1 + (1 << (usize::from(marker) - 0xD0))),
            0xA0..=0xBF => Some(1 + usize::from(marker & 0x1F)),
            0xC4 => Some(1 + 1 + read_width(buf, after, 1)?),
            0xC5 => Some(1 + 2 + read_width(buf, after, 2)?),
            0xC6 => Some(1 + 4 + read_width(buf, after, 4)?),
            0xD9 => Some(1 + 1 + read_width(buf, after, 1)?),
            0xDA => Some(1 + 2 + read_width(buf, after, 2)?),
            0xDB => Some(1 + 4 + read_width(buf, after, 4)?),
            0x80..=0x8F => {
                let n = usize::from(marker & 0x0F);
                let mut p = after;
                for _ in 0..n {
                    let k = value_len(buf, p)?;
                    p += k;
                    let v = value_len(buf, p)?;
                    p += v;
                }
                Some(p - pos)
            }
            0xDE => {
                let n = read_width(buf, after, 2)?;
                map_len(buf, after + 2, n, pos)
            }
            _ => None,
        }
    }

    fn map_len(buf: &[u8], mut p: usize, n: usize, pos: usize) -> Option<usize> {
        for _ in 0..n {
            let k = value_len(buf, p)?;
            p += k;
            let v = value_len(buf, p)?;
            p += v;
        }
        Some(p - pos)
    }
}

/// Locate the REAL MessagePack bin header of the named map field `key`
/// by walking the produced frame (marker byte included, no arithmetic).
/// Returns `(field_start, payload_start)` — the header spans
/// `field_start..payload_start` and consists of the bin marker plus its
/// marker-dependent fixed-width declared length (`0xC4` + 1 byte,
/// `0xC5` + 2 bytes, `0xC6` + 4 bytes; rmp 0.8.15 `encode/bin.rs`), and
/// the payload starts at `payload_start`. The declared length bytes are
/// part of the located span. `None` when the frame does not parse or the
/// field is not a bin value.
pub(crate) fn locate_bin_field(frame: &[u8], key: &str) -> Option<(usize, usize)> {
    let (map_marker, mut pos) = mp::read_u8(frame, 0)?;
    let entries = match map_marker {
        0x80..=0x8F => usize::from(map_marker & 0x0F),
        0xDE => mp::read_width(frame, pos, 2)?,
        0xDF => mp::read_width(frame, pos, 4)?,
        _ => return None,
    };
    if map_marker == 0xDE || map_marker == 0xDF {
        pos += if map_marker == 0xDE { 2 } else { 4 };
    }
    for _ in 0..entries {
        let klen_start = pos;
        let ktotal = mp::value_len(frame, pos)?;
        // Decode the key string.
        let (km, kafter) = mp::read_u8(frame, pos)?;
        let klen = match km {
            0xA0..=0xBF => usize::from(km & 0x1F),
            0xD9 => {
                let (l, _) = mp::read_u8(frame, kafter)?;
                usize::from(l)
            }
            0xDA => mp::read_width(frame, kafter, 2)?,
            _ => return None,
        };
        let kbody = kafter
            + if km == 0xD9 {
                1
            } else if km == 0xDA {
                2
            } else {
                0
            };
        if kbody + klen > frame.len() {
            return None;
        }
        let key_name = std::str::from_utf8(&frame[kbody..kbody + klen]).ok()?;
        let vpos = klen_start + ktotal;
        let (vm, _) = mp::read_u8(frame, vpos)?;
        let vtotal = mp::value_len(frame, vpos)?;
        if key_name == key {
            let len_width = match vm {
                0xC4 => 1,
                0xC5 => 2,
                0xC6 => 4,
                _ => return None,
            };
            // Bounds check before slicing: marker + declared-length bytes
            // must exist (payload bounds were checked by `value_len`).
            if vpos + 1 + len_width > frame.len() {
                return None;
            }
            return Some((vpos, vpos + 1 + len_width));
        }
        pos = vpos + vtotal;
    }
    None
}

/// Rewrite the REAL MessagePack bin header of the named map field `key`
/// so it declares `new_len` bytes, keeping the original payload bytes
/// (which are then shorter than declared, or longer). The header is
/// located by [`locate_bin_field`], never by arithmetic. A declared
/// length equal to the original one preserves the original marker width,
/// so the rewrite is byte-identical; a different length is re-encoded at
/// its minimal marker-compatible width (`0xC4`+u8, `0xC5`+u16be,
/// `0xC6`+u32be — the exact widths rmp's `write_bin_len` produces).
/// `None` when the frame does not parse, the field is not a bin value,
/// or `new_len` does not fit any bin header.
pub(crate) fn inflate_bin_declared_len(frame: &[u8], key: &str, new_len: u64) -> Option<Vec<u8>> {
    let (field_start, payload_start) = locate_bin_field(frame, key)?;
    // Bounds: the located header (marker + declared length) must exist.
    if payload_start > frame.len() {
        return None;
    }
    let marker = frame[field_start];
    let orig_width = match marker {
        0xC4 => 1,
        0xC5 => 2,
        0xC6 => 4,
        _ => return None,
    };
    let orig_declared = mp::read_width(frame, field_start + 1, orig_width)?;
    if u64::try_from(orig_declared).ok()? == new_len {
        // Same declared length: preserve the original marker width so the
        // rewrite is byte-identical (the byte-identity control).
        return Some(frame.to_vec());
    }
    let mut out = Vec::with_capacity(frame.len() + 4);
    // Frame prefix copied verbatim up to the bin marker.
    out.extend_from_slice(&frame[..field_start]);
    // New marker + fixed-width declared length only.
    if let Ok(len) = u8::try_from(new_len) {
        out.push(0xC4);
        out.push(len);
    } else if let Ok(len) = u16::try_from(new_len) {
        out.push(0xC5);
        out.extend_from_slice(&len.to_be_bytes());
    } else {
        let len = u32::try_from(new_len).ok()?;
        out.push(0xC6);
        out.extend_from_slice(&len.to_be_bytes());
    }
    // Payload starts after the ORIGINAL header's declared-length bytes.
    out.extend_from_slice(&frame[payload_start..]);
    Some(out)
}

/// Read the REAL top-level MessagePack map header of a producer frame:
/// `(marker, declared_count, header_width_in_bytes)` at offset 0. `None`
/// when the frame is empty or does not start with a map marker.
pub(crate) fn read_map_header(frame: &[u8]) -> Option<(u8, usize, usize)> {
    let &marker = frame.first()?;
    let (count, width) = match marker {
        0x80..=0x8F => (usize::from(marker & 0x0F), 1),
        0xDE => (mp::read_width(frame, 1, 2)?, 3),
        0xDF => (mp::read_width(frame, 1, 4)?, 5),
        _ => return None,
    };
    Some((marker, count, width))
}

/// Rewrite the REAL top-level map header of `frame` so it declares
/// `new_count` entries, keeping every body byte unchanged (entries the
/// header now claims but the body does not carry are simply missing —
/// exactly the hostile shape "declared count exceeds available entries").
/// The replacement header is the minimal-width encoding of `new_count`
/// (fixmap ≤ 15, map16 ≤ 65 535, map32 otherwise). `None` when the frame
/// does not start with a map header.
pub(crate) fn rewrite_map_count(frame: &[u8], new_count: usize) -> Option<Vec<u8>> {
    let (_, _, old_width) = read_map_header(frame)?;
    let mut out = Vec::with_capacity(frame.len() + 4);
    match new_count {
        0..=15 => {
            out.push(0x80 | u8::try_from(new_count).ok()?);
        }
        16..=65_535 => {
            out.push(0xDE);
            out.extend_from_slice(&u16::try_from(new_count).ok()?.to_be_bytes());
        }
        _ => {
            let n = u32::try_from(new_count).ok()?;
            out.push(0xDF);
            out.extend_from_slice(&n.to_be_bytes());
        }
    }
    out.extend_from_slice(&frame[old_width..]);
    Some(out)
}

/// Producer-seeded map-frame mutation: append one UNKNOWN map field with
/// key `key` and raw value bytes `value`, adjusting the top-level map
/// count from the REAL producer header (count + 1). The key is encoded
/// with the same producer stack (`rmp_serde::to_vec_named` over a `&str`,
/// the msgpack str form serde's derived field names use). `None` when the
/// frame does not start with a map header or the count overflows.
pub(crate) fn append_unknown_map_field(frame: &[u8], key: &str, value: &[u8]) -> Option<Vec<u8>> {
    let (_, count, _) = read_map_header(frame)?;
    let mut out = rewrite_map_count(frame, count.checked_add(1)?)?;
    out.extend_from_slice(&rmp_serde::to_vec_named(&key).expect("encode unknown field key"));
    out.extend_from_slice(value);
    Some(out)
}

/// The fixture peer address (loopback; subnet derivation input).
pub(crate) fn peer_addr() -> SocketAddr {
    SocketAddr::new(IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1)), 44_000)
}

pub(crate) fn fixture_subnet() -> shamir_connect::server::lockout::Subnet {
    subnet_of(peer_addr().ip())
}

#[cfg(test)]
mod locator_controls {
    use super::*;

    /// Control: the located span is the REAL bin header (marker + encoded
    /// declared length) and the payload follows it exactly; a same-length
    /// rewrite is byte-identical and decodes to the same value; a +1
    /// rewrite is refused by the decoder.
    #[test]
    fn auth_init_bin_span_is_real_header() {
        let seed = auth_init_seed("alice");
        let nonce = vec![7u8; 32];
        let (field_start, payload_start) = locate_bin_field(&seed, "client_nonce")
            .unwrap_or_else(|| panic!("client_nonce bin header not located"));
        assert_eq!(seed[field_start], 0xC4, "span is not a bin8 marker");
        assert_eq!(
            usize::from(seed[field_start + 1]),
            32,
            "declared length is not 32"
        );
        assert_eq!(
            payload_start - field_start,
            2,
            "span must be marker + one length byte"
        );
        assert_eq!(
            &seed[payload_start..payload_start + nonce.len()],
            nonce.as_slice(),
            "payload does not follow the located header"
        );
        let same = inflate_bin_declared_len(&seed, "client_nonce", 32)
            .unwrap_or_else(|| panic!("same-length rewrite failed"));
        assert_eq!(same, seed, "same-length rewrite must be byte-identical");
        let decoded: AuthInit = rmp_serde::from_slice(&same)
            .unwrap_or_else(|e| panic!("same-length rewrite does not decode: {e}"));
        assert_eq!(decoded.client_nonce, nonce, "decoded value changed");
        let inflated = inflate_bin_declared_len(&seed, "client_nonce", 33)
            .unwrap_or_else(|| panic!("+1 rewrite failed"));
        assert!(
            rmp_serde::from_slice::<AuthInit>(&inflated).is_err(),
            "decoder did not observe the rewritten declared length"
        );
    }
}
