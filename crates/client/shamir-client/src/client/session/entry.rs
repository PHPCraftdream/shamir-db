//! Handshake entry points: [`Client::connect`]/[`Client::connect_key`]
//! (TCP+TLS), [`Client::connect_local`]/[`Client::connect_key_local`] (IPC),
//! [`Client::connect_key_plain`] (loopback plain TCP) and the reconnect
//! family ([`Client::reconnect`], [`Client::reconnect_plain`],
//! [`Client::reconnect_local`]).

use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;
use std::time::Duration;

use rustls::crypto::aws_lc_rs::default_provider;
use tokio::io::AsyncRead;

use shamir_connect::common::crypto::sha256;
use shamir_connect::common::handle::SessionHandle;
use shamir_connect::common::time::UnixNanos;
use shamir_connect::common::transcript::SessionBindingProfile;
use shamir_connect::common::types::limits::MAX_PRE_AUTH_FRAME;
use shamir_connect::common::types::ProtocolVersion;
use shamir_connect::common::username::NormalizedUsername;
use shamir_connect::frames::reconnect::{
    ReconnectChallengeFrame, ReconnectGrantFrame, ReconnectProofFrame, ReconnectRequestFrame,
};
use shamir_connect::frames::session::{listener_profile_name, SESSION_AUDIENCE};
use shamir_connect::server::family::reconnect::{
    build_reconnect_challenge_transcript, build_reconnect_proof_transcript,
    verify_reconnect_challenge, ReconnectChallenge,
};
use shamir_transport_tcp::framing::{read_frame, write_frame, FrameError, MAX_FRAME_SIZE_DEFAULT};
use shamir_types::core::own_frame::on_heap;

use crate::client::handshake::{
    fresh_client_nonce, run_key_login, run_scram, CredentialKey, KeyLoginOutcome, KeyLoginRequest,
    ScramOutcome, ScramRequest, PHASE_KDF, PHASE_KEY_LOGIN, PHASE_SCRAM,
};
use crate::client::session::client::{Client, SessionMeta};
use crate::client::session::entry_ws::bound_handshake;
use crate::client::session::options::{
    effective_timeout, ConnectLocalOptions, ConnectOptions, KeyConnectOptions, KeyLocalOptions,
    ReconnectLocalOptions, ReconnectOptions, DEFAULT_HANDSHAKE_TIMEOUT,
};
use crate::client::transport::{
    dial_ipc, dial_tcp_plain, dial_tcp_tls, ChannelBinding, Dialed, LifecycleHooks,
};
use crate::error::ClientError;

/// Handshake phases for [`ClientError::HandshakeTimeout`] diagnostics —
/// stored in a shared atomic and updated before each stage.
const PHASE_DNS: u8 = 0;
pub(in crate::client) const PHASE_TCP: u8 = 1;
pub(in crate::client) const PHASE_TLS: u8 = 2;
pub(in crate::client) const PHASE_RECONNECT: u8 = 6;

pub(in crate::client) fn phase_name(phase: u8) -> &'static str {
    match phase {
        PHASE_DNS => "dns",
        PHASE_TCP => "tcp",
        PHASE_TLS => "tls",
        PHASE_SCRAM => "scram",
        PHASE_KDF => "kdf",
        PHASE_KEY_LOGIN => "key_login",
        PHASE_RECONNECT => "reconnect",
        _ => "unknown",
    }
}

pub(in crate::client) fn session_meta(
    outcome: ScramOutcome,
    binding: ChannelBinding,
    account: String,
    request_timeout: Option<Duration>,
    origin: Option<String>,
) -> SessionMeta {
    let ScramOutcome {
        verified,
        grant,
        holder,
        server_query_version,
        kdf_upgrade_required,
    } = outcome;
    SessionMeta {
        internal_identity: *grant.internal_identity.as_bytes(),
        handle: *grant.handle.as_bytes(),
        generation: grant.generation.as_u64(),
        generation_nonce: *grant.generation_nonce.as_bytes(),
        connection_nonce: *grant.connection_nonce.as_bytes(),
        holder: Arc::new(holder),
        pinned_hash: verified.pinned_hash,
        expires_at_ns: grant.expires_at_ns,
        server_query_version,
        request_timeout,
        rotation_in_progress: verified.auth_ok.rotation_in_progress,
        kdf_upgrade_required,
        // FK1-D §4: dictionaries delivered at THIS authorization (moved out
        // of the verified reply — consumed exactly once).
        dictionaries: grant.dictionaries,
        server_identity_version: 0,
        origin,
        binding,
        account: Some(account),
    }
}

/// Bundled key-login inputs (keeps helper signatures under the
/// `too_many_arguments` lint threshold).
pub(super) struct KeyLoginInputs {
    pub(super) username: NormalizedUsername,
    pub(super) kid: String,
    pub(super) credential: CredentialKey,
    pub(super) trusted_pin: [u8; 32],
    pub(super) canonical_authority: String,
    pub(super) origin: Option<String>,
    pub(super) request_timeout: Option<Duration>,
}

impl Client {
    /// Run the full TCP→TLS→SCRAM handshake and return a ready client.
    pub async fn connect(opts: ConnectOptions) -> Result<Self, ClientError> {
        let limit = effective_timeout(opts.handshake_timeout, Some(DEFAULT_HANDSHAKE_TIMEOUT));
        let budget = limit.unwrap_or_default();
        let deadline = limit.map(|d| tokio::time::Instant::now() + d);
        on_heap(|| Self::connect_until(opts, budget, deadline)).await
    }

    /// [`Self::connect`] against an ABSOLUTE deadline shared by the caller, so
    /// a multi-step connect (DNS + several address attempts) spends ONE
    /// `handshake_timeout` budget in total instead of re-arming per step.
    async fn connect_until(
        opts: ConnectOptions,
        hs_budget: std::time::Duration,
        hs_deadline: Option<tokio::time::Instant>,
    ) -> Result<Self, ClientError> {
        // Install rustls crypto provider once. `install_default` is a
        // no-op on second call.
        let _ = default_provider().install_default();

        let username = NormalizedUsername::from_raw(&opts.username)
            .map_err(|e| ClientError::InvalidUsername(e.to_string()))?;

        // ONE terminal deadline bounds the WHOLE handshake — the TCP connect,
        // TLS negotiation, every SCRAM frame read/write and the blocking KDF
        // derivation await (RV-CLIENT-NODE-1CFB3796). `connect_timeout`
        // additionally bounds just the TCP-connect step inside it.
        // Phase tracking: the timeout error reports the stage the handshake
        // was ACTUALLY in when the deadline elapsed (never a guessed phase).
        let phase = Arc::new(AtomicU8::new(PHASE_TCP));
        let fut = on_heap(|| Self::handshake(opts, username, phase.clone()));
        match hs_deadline {
            None => fut.await,
            Some(dl) => tokio::time::timeout_at(dl, fut).await.map_err(|_| {
                ClientError::HandshakeTimeout(
                    hs_budget,
                    Arc::from(phase_name(phase.load(Ordering::Relaxed))),
                )
            })?,
        }
    }

    /// Resolve `host:port` and connect — trying EVERY resolved address in
    /// order (RV-CLIENT-NODE-8FB7D9BF). This is the SINGLE production
    /// hostname path: the Node binding calls it directly and performs no
    /// address parsing of its own. IP literals connect directly; a hostname
    /// is DNS-resolved under the `handshake_timeout` budget (a DNS stall
    /// reports the `dns` phase), and each candidate address receives the
    /// SAME absolute deadline: DNS and every address attempt together spend
    /// ONE `handshake_timeout` (it never re-arms per attempt).
    pub async fn connect_host(
        host: &str,
        port: u16,
        mut opts: ConnectOptions,
    ) -> Result<Self, ClientError> {
        let limit = effective_timeout(opts.handshake_timeout, Some(DEFAULT_HANDSHAKE_TIMEOUT));
        let budget = limit.unwrap_or_default();
        let deadline = limit.map(|d| tokio::time::Instant::now() + d);

        // IP literal: no resolver involved.
        if let Ok(ip) = host.parse::<IpAddr>() {
            opts.addr = SocketAddr::new(ip, port);
            return on_heap(|| Self::connect_until(opts, budget, deadline)).await;
        }

        let candidate = format!("{host}:{port}");
        let lookup = tokio::net::lookup_host(&candidate);
        let addrs: Vec<SocketAddr> = match deadline {
            None => lookup.await?.collect(),
            Some(dl) => tokio::time::timeout_at(dl, lookup)
                .await
                .map_err(|_| {
                    ClientError::HandshakeTimeout(budget, Arc::from(phase_name(PHASE_DNS)))
                })?
                .map_err(ClientError::from)?
                .collect(),
        };
        if addrs.is_empty() {
            return Err(ClientError::Io(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("host resolved to no addresses: {candidate}"),
            )));
        }

        let mut last: Option<ClientError> = None;
        for addr in addrs {
            opts.addr = addr;
            match on_heap(|| Self::connect_until(opts.clone(), budget, deadline)).await {
                Ok(client) => return Ok(client),
                // The server answered: show its pin instead of trying the next address.
                Err(e @ ClientError::UnknownServer { .. }) => return Err(e),
                Err(e) => last = Some(e),
            }
        }
        Err(last.expect("at least one resolved address attempted"))
    }

    /// The handshake proper: TCP connect → TLS → SCRAM → [`Self::assemble`].
    /// Bounded as a whole by `ConnectOptions::handshake_timeout` (see
    /// [`Self::connect`]); `connect_timeout` bounds the TCP step inside.
    async fn handshake(
        opts: ConnectOptions,
        username: NormalizedUsername,
        phase: Arc<AtomicU8>,
    ) -> Result<Self, ClientError> {
        let mut dialed = on_heap(|| {
            dial_tcp_tls(
                opts.addr,
                &opts.server_name,
                opts.connect_timeout,
                Some(phase.as_ref()),
            )
        })
        .await?;
        let account = username.as_str().to_owned();

        let outcome = on_heap(|| {
            run_scram(
                &mut dialed.read,
                &mut dialed.write,
                ScramRequest {
                    username,
                    binding: dialed.binding,
                    trusted_pin: opts.trusted_pin,
                    protocol_version: ProtocolVersion(2),
                    accept_new_host: opts.accept_new_host,
                    password: &opts.password,
                    origin: None,
                    phase: Some(phase.as_ref()),
                },
            )
        })
        .await?;

        Ok(Self::assemble(
            dialed.read,
            dialed.write,
            session_meta(outcome, dialed.binding, account, opts.request_timeout, None),
            LifecycleHooks::default(),
        ))
    }

    /// Run the full IPC→SCRAM handshake (no TLS) over a local Unix domain
    /// socket / Windows Named Pipe and return a ready client. Shares
    /// `run_scram` with [`Client::connect`] — same SCRAM flow, same
    /// `auth_ok`/TOFU-pin handling — only the transport setup and the
    /// `ChannelBinding` fed to `run_scram` differ (spec TRANSPORT_UNIX.md:
    /// `binding_mode = 0x00`, zeroed channel binding).
    pub async fn connect_local(opts: ConnectLocalOptions) -> Result<Self, ClientError> {
        let username = NormalizedUsername::from_raw(&opts.username)
            .map_err(|e| ClientError::InvalidUsername(e.to_string()))?;
        let limit = opts.handshake_timeout;
        let phase = AtomicU8::new(PHASE_SCRAM);
        let fut = on_heap(|| Self::handshake_local(opts, username, &phase));
        bound_handshake(limit, &phase, fut).await
    }

    async fn handshake_local(
        opts: ConnectLocalOptions,
        username: NormalizedUsername,
        phase: &AtomicU8,
    ) -> Result<Self, ClientError> {
        // ---- IPC connect (no TLS) ----
        let mut dialed = on_heap(|| dial_ipc(&opts.addr, opts.connect_timeout)).await?;
        let account = username.as_str().to_owned();

        let outcome = on_heap(|| {
            run_scram(
                &mut dialed.read,
                &mut dialed.write,
                ScramRequest {
                    username,
                    binding: dialed.binding,
                    trusted_pin: opts.trusted_pin,
                    protocol_version: ProtocolVersion(2),
                    accept_new_host: opts.accept_new_host,
                    password: &opts.password,
                    origin: None,
                    phase: Some(phase),
                },
            )
        })
        .await?;

        Ok(Self::assemble(
            dialed.read,
            dialed.write,
            session_meta(outcome, dialed.binding, account, opts.request_timeout, None),
            LifecycleHooks::default(),
        ))
    }

    /// Shared tail for every key-login path: run the key login on an
    /// already-dialed transport and assemble the client.
    pub(super) async fn key_and_assemble<R>(
        mut dialed: Dialed<R>,
        inputs: KeyLoginInputs,
        phase: Option<&AtomicU8>,
    ) -> Result<Self, ClientError>
    where
        R: AsyncRead + Unpin + Send + 'static,
    {
        let KeyLoginInputs {
            username,
            kid,
            credential,
            trusted_pin,
            canonical_authority,
            origin,
            request_timeout,
        } = inputs;
        let account = username.as_str().to_owned();
        let KeyLoginOutcome {
            grant,
            holder,
            pinned_hash,
            server_identity_version,
        } = on_heap(|| {
            run_key_login(
                &mut dialed.read,
                &mut dialed.write,
                KeyLoginRequest {
                    username: account.clone(),
                    kid,
                    credential: &credential,
                    binding: dialed.binding,
                    trusted_pin,
                    canonical_authority,
                    origin: origin.clone(),
                    phase,
                },
            )
        })
        .await?;
        Ok(Self::assemble(
            dialed.read,
            dialed.write,
            SessionMeta {
                internal_identity: *grant.internal_identity.as_bytes(),
                handle: *grant.handle.as_bytes(),
                generation: grant.generation.as_u64(),
                generation_nonce: *grant.generation_nonce.as_bytes(),
                connection_nonce: *grant.connection_nonce.as_bytes(),
                holder: Arc::new(holder),
                pinned_hash,
                expires_at_ns: grant.expires_at_ns,
                server_query_version: grant.server_query_version,
                request_timeout,
                rotation_in_progress: None,
                kdf_upgrade_required: false,
                dictionaries: grant.dictionaries,
                server_identity_version,
                origin,
                binding: dialed.binding,
                account: Some(account),
            },
            LifecycleHooks::default(),
        ))
    }

    /// Run the full TCP→TLS→key-login handshake and return a ready client.
    /// Same transport and trust model as [`Client::connect`] but the
    /// credential is an enrolled signing key instead of a password
    /// (no Argon2id KDF on the server).
    pub async fn connect_key(opts: KeyConnectOptions) -> Result<Self, ClientError> {
        let _ = default_provider().install_default();
        let username = NormalizedUsername::from_raw(&opts.username)
            .map_err(|e| ClientError::InvalidUsername(e.to_string()))?;
        let limit = effective_timeout(opts.handshake_timeout, Some(DEFAULT_HANDSHAKE_TIMEOUT));
        let budget = limit.unwrap_or_default();
        let deadline = limit.map(|d| tokio::time::Instant::now() + d);
        let phase = Arc::new(AtomicU8::new(PHASE_TCP));
        let fut = on_heap(|| Self::handshake_key(opts, username, phase.clone()));
        match deadline {
            None => fut.await,
            Some(dl) => tokio::time::timeout_at(dl, fut).await.map_err(|_| {
                ClientError::HandshakeTimeout(
                    budget,
                    Arc::from(phase_name(phase.load(Ordering::Relaxed))),
                )
            })?,
        }
    }

    async fn handshake_key(
        opts: KeyConnectOptions,
        username: NormalizedUsername,
        phase: Arc<AtomicU8>,
    ) -> Result<Self, ClientError> {
        let dialed = on_heap(|| {
            dial_tcp_tls(
                opts.addr,
                &opts.server_name,
                opts.connect_timeout,
                Some(phase.as_ref()),
            )
        })
        .await?;
        let canonical_authority = opts.authority_to_sign();
        on_heap(|| {
            Self::key_and_assemble(
                dialed,
                KeyLoginInputs {
                    username,
                    kid: opts.kid,
                    credential: opts.credential,
                    trusted_pin: opts.trusted_pin,
                    canonical_authority,
                    origin: opts.origin,
                    request_timeout: opts.request_timeout,
                },
                Some(phase.as_ref()),
            )
        })
        .await
    }

    /// Key login over plain loopback TCP (no TLS). The server accepts plain
    /// TCP on loopback only, so a non-loopback `opts.addr` is refused before
    /// any socket is opened. `opts.server_name` is ignored.
    pub async fn connect_key_plain(opts: KeyConnectOptions) -> Result<Self, ClientError> {
        if !opts.addr.ip().to_canonical().is_loopback() {
            return Err(ClientError::handshake("plain TCP is loopback-only"));
        }
        let username = NormalizedUsername::from_raw(&opts.username)
            .map_err(|e| ClientError::InvalidUsername(e.to_string()))?;
        let limit = effective_timeout(opts.handshake_timeout, Some(DEFAULT_HANDSHAKE_TIMEOUT));
        let budget = limit.unwrap_or_default();
        let deadline = limit.map(|d| tokio::time::Instant::now() + d);
        let phase = Arc::new(AtomicU8::new(PHASE_TCP));
        let fut = on_heap(|| Self::handshake_key_plain(opts, username, phase.clone()));
        match deadline {
            None => fut.await,
            Some(dl) => tokio::time::timeout_at(dl, fut).await.map_err(|_| {
                ClientError::HandshakeTimeout(
                    budget,
                    Arc::from(phase_name(phase.load(Ordering::Relaxed))),
                )
            })?,
        }
    }

    async fn handshake_key_plain(
        opts: KeyConnectOptions,
        username: NormalizedUsername,
        phase: Arc<AtomicU8>,
    ) -> Result<Self, ClientError> {
        let dialed = on_heap(|| dial_tcp_plain(opts.addr, opts.connect_timeout)).await?;
        let canonical_authority = opts.authority_to_sign();
        on_heap(|| {
            Self::key_and_assemble(
                dialed,
                KeyLoginInputs {
                    username,
                    kid: opts.kid,
                    credential: opts.credential,
                    trusted_pin: opts.trusted_pin,
                    canonical_authority,
                    origin: opts.origin,
                    request_timeout: opts.request_timeout,
                },
                Some(phase.as_ref()),
            )
        })
        .await
    }

    /// Key login over local IPC (Unix domain socket / Windows Named Pipe).
    /// No TLS — matching [`Client::connect_local`].
    pub async fn connect_key_local(opts: KeyLocalOptions) -> Result<Self, ClientError> {
        let username = NormalizedUsername::from_raw(&opts.username)
            .map_err(|e| ClientError::InvalidUsername(e.to_string()))?;
        let limit = opts.handshake_timeout;
        let phase = AtomicU8::new(PHASE_KEY_LOGIN);
        let fut = on_heap(|| Self::key_login_local(opts, username, &phase));
        bound_handshake(limit, &phase, fut).await
    }

    async fn key_login_local(
        opts: KeyLocalOptions,
        username: NormalizedUsername,
        phase: &AtomicU8,
    ) -> Result<Self, ClientError> {
        let dialed = on_heap(|| dial_ipc(&opts.addr, opts.connect_timeout)).await?;
        // The server's default authority of a local listener is its endpoint.
        let canonical_authority = if opts.canonical_authority.is_empty() {
            opts.addr.clone()
        } else {
            opts.canonical_authority
        };
        on_heap(|| {
            Self::key_and_assemble(
                dialed,
                KeyLoginInputs {
                    username,
                    kid: opts.kid,
                    credential: opts.credential,
                    trusted_pin: opts.trusted_pin,
                    canonical_authority,
                    origin: opts.origin,
                    request_timeout: opts.request_timeout,
                },
                Some(phase),
            )
        })
        .await
    }

    /// One reconnect exchange over an already-dialed transport: request,
    /// challenge verification (signature, pin, expiry, nonce/echo and
    /// binding checks — ALL before any proof is disclosed), proof, grant.
    /// On ANY mismatch the error is [`ClientError::PrimaryLoginRequired`] or
    /// a handshake error; no proof is ever sent to an unverified challenge.
    pub(crate) async fn reconnect_exchange<R, W>(
        &self,
        r: &mut R,
        w: &mut W,
        binding: ChannelBinding,
        phase: Option<&AtomicU8>,
    ) -> Result<SessionMeta, ClientError>
    where
        R: AsyncRead + Unpin,
        W: tokio::io::AsyncWrite + Unpin,
    {
        if let Some(phase) = phase {
            phase.store(PHASE_RECONNECT, Ordering::Relaxed);
        }

        let client_nonce = fresh_client_nonce()?;

        let request = ReconnectRequestFrame {
            handle: SessionHandle::from_bytes(*self.handle),
            client_nonce,
            audience: SESSION_AUDIENCE.to_owned(),
            origin: self.origin.clone(),
            listener_profile: listener_profile_name(binding.transport).to_owned(),
            transport_kind: binding.transport,
            binding_mode: binding.mode,
            tls_exporter_or_zeros: binding.exporter,
            server_identity_version: self.server_identity_version,
        };
        let bytes = request
            .encode()
            .map_err(|error| ClientError::Protocol(format!("reconnect request encode: {error}")))?;
        write_frame(&mut *w, &bytes)
            .await
            .map_err(|e| ClientError::transport("send reconnect request", e))?;

        let bytes = read_frame(&mut *r, MAX_PRE_AUTH_FRAME)
            .await
            .map_err(|e| match e {
                FrameError::PeerEof | FrameError::PeerClose => ClientError::PrimaryLoginRequired,
                other => ClientError::transport("read reconnect challenge", other),
            })?;
        let frame = match ReconnectChallengeFrame::decode(&bytes) {
            Ok(frame) => frame,
            Err(error) => return Err(ClientError::handshake_with(error.to_string(), error)),
        };

        let challenge = ReconnectChallenge {
            handle_digest: frame.handle_digest,
            generation: frame.generation,
            generation_nonce: frame.generation_nonce,
            client_nonce: frame.client_nonce,
            server_nonce: frame.server_nonce,
            new_connection_nonce: frame.new_connection_nonce,
            audience: frame.audience,
            origin: frame.origin,
            binding: SessionBindingProfile::new(
                frame.listener_profile,
                frame.transport_kind,
                frame.binding_mode,
                frame.tls_exporter_or_zeros,
            ),
            server_identity_key: frame.server_identity_key,
            server_identity_version: frame.server_identity_version,
            expires_at_ns: frame.expires_at_ns,
            challenge_sig: frame.challenge_sig,
        };

        // 1. Server identity proof over the challenge transcript.
        if !verify_reconnect_challenge(&challenge) {
            return Err(ClientError::handshake_with(
                "reconnect challenge signature invalid",
                shamir_connect::Error::ServerSignatureInvalid,
            ));
        }
        // 2. The signing key must be the pinned one — a changed server
        //    identity is refused outright.
        if sha256(&challenge.server_identity_key) != self.pinned_hash {
            return Err(ClientError::handshake_with(
                "reconnect server identity changed",
                shamir_connect::Error::ServerIdentityChanged,
            ));
        }
        // A login that reported the identity version pins it too (0: unknown).
        if self.server_identity_version != 0
            && challenge.server_identity_version != self.server_identity_version
        {
            return Err(ClientError::handshake_with(
                "reconnect server identity version changed",
                shamir_connect::Error::ServerIdentityChanged,
            ));
        }
        // 3. Live clock for the expiry check.
        let now_ns = UnixNanos::try_now()
            .map_err(|e| {
                ClientError::handshake_with(
                    "clock unavailable",
                    shamir_connect::Error::Environment(e),
                )
            })?
            .as_u64();
        // 4. Expired challenge, echoed-nonce mismatch, or handle/generation/
        //    generation_nonce divergence (lost successor or server restart)
        //    all mean this session can no longer be resumed here: primary
        //    login. NO proof is sent.
        if now_ns > challenge.expires_at_ns
            || challenge.client_nonce != client_nonce
            || challenge.handle_digest != self.handle_digest
            || challenge.generation != self.generation
            || challenge.generation_nonce != *self.generation_nonce
            || challenge.new_connection_nonce.iter().all(|&b| b == 0)
        {
            return Err(ClientError::PrimaryLoginRequired);
        }
        // 5. Audience, origin and channel binding must match the live
        //    transport (anti-downgrade).
        if challenge.audience != SESSION_AUDIENCE
            || challenge.origin != self.origin
            || challenge.binding.transport_kind != binding.transport
            || challenge.binding.binding_mode != binding.mode
            || challenge.binding.tls_exporter_or_zeros != binding.exporter
            || challenge.binding.listener_profile != listener_profile_name(binding.transport)
        {
            return Err(ClientError::handshake_with(
                "reconnect binding mismatch",
                shamir_connect::Error::AuthFailed,
            ));
        }

        let challenge_transcript = build_reconnect_challenge_transcript(&challenge);
        let proof_transcript = build_reconnect_proof_transcript(&challenge_transcript);
        let proof = self.holder.prove(&proof_transcript);
        let bytes = ReconnectProofFrame { proof }
            .encode()
            .map_err(|error| ClientError::Protocol(format!("reconnect proof encode: {error}")))?;
        write_frame(&mut *w, &bytes)
            .await
            .map_err(|e| ClientError::transport("send reconnect proof", e))?;

        let bytes = read_frame(&mut *r, MAX_FRAME_SIZE_DEFAULT)
            .await
            .map_err(|e| match e {
                FrameError::PeerEof | FrameError::PeerClose => ClientError::PrimaryLoginRequired,
                other => ClientError::transport("read reconnect grant", other),
            })?;
        let frame = match ReconnectGrantFrame::decode(&bytes) {
            Ok(frame) => frame,
            Err(error) => return Err(ClientError::handshake_with(error.to_string(), error)),
        };
        let grant = frame.session;

        let expected_generation = self
            .generation
            .checked_add(1)
            .ok_or(ClientError::PrimaryLoginRequired)?;
        if grant.internal_identity.as_bytes() != &*self.internal_identity
            || grant.generation.as_u64() != expected_generation
        {
            return Err(ClientError::PrimaryLoginRequired);
        }
        if grant.connection_nonce.as_bytes() != &challenge.new_connection_nonce {
            return Err(ClientError::Protocol(
                "reconnect grant connection nonce mismatch".into(),
            ));
        }

        // The session lives on in the successor.
        self.ends_on_close.store(false, Ordering::Release);
        Ok(SessionMeta {
            internal_identity: *grant.internal_identity.as_bytes(),
            handle: *grant.handle.as_bytes(),
            generation: grant.generation.as_u64(),
            generation_nonce: *grant.generation_nonce.as_bytes(),
            connection_nonce: *grant.connection_nonce.as_bytes(),
            holder: Arc::clone(&self.holder),
            pinned_hash: self.pinned_hash,
            expires_at_ns: grant.expires_at_ns,
            server_query_version: grant.server_query_version,
            request_timeout: self.request_timeout,
            rotation_in_progress: self.rotation_in_progress.clone(),
            kdf_upgrade_required: self.kdf_upgrade_required,
            dictionaries: grant.dictionaries,
            server_identity_version: challenge.server_identity_version,
            origin: self.origin.clone(),
            binding,
            account: self.account.clone(),
        })
    }

    /// Resume a live session family on a fresh TCP+TLS connection via the
    /// reconnect handshake (challenge/proof, no Argon2id KDF). The session
    /// must still be live server-side; any divergence fails with
    /// [`ClientError::PrimaryLoginRequired`].
    pub async fn reconnect(&self, opts: ReconnectOptions) -> Result<Self, ClientError> {
        let _ = default_provider().install_default();
        let limit = effective_timeout(opts.handshake_timeout, Some(DEFAULT_HANDSHAKE_TIMEOUT));
        let budget = limit.unwrap_or_default();
        let deadline = limit.map(|d| tokio::time::Instant::now() + d);
        let phase = Arc::new(AtomicU8::new(PHASE_TCP));
        let fut = async {
            let mut dialed = on_heap(|| {
                dial_tcp_tls(
                    opts.addr,
                    &opts.server_name,
                    opts.connect_timeout,
                    Some(phase.as_ref()),
                )
            })
            .await?;
            let mut meta = on_heap(|| {
                self.reconnect_exchange(
                    &mut dialed.read,
                    &mut dialed.write,
                    dialed.binding,
                    Some(phase.as_ref()),
                )
            })
            .await?;
            meta.request_timeout = opts.request_timeout.or(self.request_timeout);
            Ok::<Self, ClientError>(Self::assemble(
                dialed.read,
                dialed.write,
                meta,
                LifecycleHooks::default(),
            ))
        };
        match deadline {
            None => fut.await,
            Some(dl) => tokio::time::timeout_at(dl, fut).await.map_err(|_| {
                ClientError::HandshakeTimeout(
                    budget,
                    Arc::from(phase_name(phase.load(Ordering::Relaxed))),
                )
            })?,
        }
    }

    /// Reconnect over plain loopback TCP (no TLS). Same loopback-only
    /// refusal as [`Client::connect_key_plain`]; `opts.server_name` is
    /// ignored.
    pub async fn reconnect_plain(&self, opts: ReconnectOptions) -> Result<Self, ClientError> {
        if !opts.addr.ip().to_canonical().is_loopback() {
            return Err(ClientError::handshake("plain TCP is loopback-only"));
        }
        let limit = effective_timeout(opts.handshake_timeout, Some(DEFAULT_HANDSHAKE_TIMEOUT));
        let budget = limit.unwrap_or_default();
        let deadline = limit.map(|d| tokio::time::Instant::now() + d);
        let phase = Arc::new(AtomicU8::new(PHASE_TCP));
        let fut = async {
            let mut dialed = on_heap(|| dial_tcp_plain(opts.addr, opts.connect_timeout)).await?;
            let mut meta = on_heap(|| {
                self.reconnect_exchange(
                    &mut dialed.read,
                    &mut dialed.write,
                    dialed.binding,
                    Some(phase.as_ref()),
                )
            })
            .await?;
            meta.request_timeout = opts.request_timeout.or(self.request_timeout);
            Ok::<Self, ClientError>(Self::assemble(
                dialed.read,
                dialed.write,
                meta,
                LifecycleHooks::default(),
            ))
        };
        match deadline {
            None => fut.await,
            Some(dl) => tokio::time::timeout_at(dl, fut).await.map_err(|_| {
                ClientError::HandshakeTimeout(
                    budget,
                    Arc::from(phase_name(phase.load(Ordering::Relaxed))),
                )
            })?,
        }
    }

    /// Reconnect over local IPC (Unix domain socket / Windows Named Pipe).
    /// No TLS — matching [`Client::connect_local`].
    pub async fn reconnect_local(&self, opts: ReconnectLocalOptions) -> Result<Self, ClientError> {
        let limit = opts.handshake_timeout;
        let phase = AtomicU8::new(PHASE_RECONNECT);
        let fut = on_heap(|| self.resume_local(opts, &phase));
        bound_handshake(limit, &phase, fut).await
    }

    async fn resume_local(
        &self,
        opts: ReconnectLocalOptions,
        phase: &AtomicU8,
    ) -> Result<Self, ClientError> {
        let mut dialed = on_heap(|| dial_ipc(&opts.addr, opts.connect_timeout)).await?;
        let mut meta = on_heap(|| {
            self.reconnect_exchange(
                &mut dialed.read,
                &mut dialed.write,
                dialed.binding,
                Some(phase),
            )
        })
        .await?;
        meta.request_timeout = opts.request_timeout.or(self.request_timeout);
        Ok(Self::assemble(
            dialed.read,
            dialed.write,
            meta,
            LifecycleHooks::default(),
        ))
    }
}
