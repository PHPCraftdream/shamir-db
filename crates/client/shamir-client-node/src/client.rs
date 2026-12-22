use std::sync::Arc;
use std::time::Duration;

use napi::bindgen_prelude::*;
use napi_derive::napi;
use tokio::sync::{watch, RwLock};

use shamir_client as core;
use shamir_query_types::wire::codec::wire_decode;
use shamir_query_types::wire::repl::ReplRequest;
use shamir_query_types::wire::{DbResponse, SessionsEnded};

use crate::connect_variants::{
    self, ConnectKeyLocalOptions, ConnectKeyOptions, ConnectKeyPlainOptions, ConnectLocalOptions,
    ConnectPlainOptions, ConnectWsBrowserOptions, ReconnectLocalOptions, ReconnectOptions,
    ReconnectPlainOptions,
};
use crate::execute::batch_reply::{encode_batch_reply, value_plans};
use crate::execute::rest_session::RestSession;
use crate::request_state::State;
use crate::secrets::{self, Snapshot};
use crate::{
    checked_port, encode_db_error, encode_wire_buffer, infra_error, millis, optional_pin,
    request_timeout_error, run_request, snapshot_bytes, unresolved_addr,
};

// --------------------------------------------------------------------------
// Connect options — JS sees a plain object with camelCase fields.
// --------------------------------------------------------------------------

/// Connection parameters passed to `ShamirClient.connect`.
#[napi(object)]
pub struct ConnectOptions {
    /// Server host (e.g. `"127.0.0.1"` or `"db.example.com"`).
    pub host: String,
    /// Server port.
    pub port: u32,
    /// SNI hostname for TLS — usually matches the cert's CN.
    pub server_name: String,
    /// Username (raw — server-side normalisation applies).
    pub username: String,
    /// Plaintext password. The owned native buffer is zeroized on drop;
    /// JavaScript strings and copies outside this buffer are not erased.
    pub password: String,
    /// Trust-on-first-use: accept whatever Ed25519 pubkey the server
    /// presents on first connection. `true` for first connect; once you
    /// persist the pin, switch to `false` and pass `trustedPin`.
    pub accept_new_host: Option<bool>,
    /// Pre-pinned `SHA256(server_ed25519_pub_key)` — 32 bytes. When
    /// supplied, mismatch fails the handshake.
    pub trusted_pin: Option<Buffer>,
    /// Deadline (ms) for the TCP connect attempt.
    pub connect_timeout_ms: Option<u32>,
    /// Deadline (ms) for the WHOLE TCP→TLS→SCRAM handshake — covers the
    /// TLS and SCRAM awaits that `connectTimeoutMs` does not
    /// (RV-CLIENT-NODE-1CFB3796). Omitted = unbounded (prior behaviour).
    pub handshake_timeout_ms: Option<u32>,
    /// Deadline (ms) for each request/response round-trip after connect.
    pub request_timeout_ms: Option<u32>,
}

/// The key choice of a password change; no default.
fn active_keys_choice(value: &str) -> Result<core::ActiveKeysChoice> {
    match value {
        "keep_active" => Ok(core::ActiveKeysChoice::KeepActive),
        "revoke_all" => Ok(core::ActiveKeysChoice::RevokeAll),
        _ => Err(Error::from_reason(
            "activeKeys must be 'keep_active' (the login keys stay usable) or 'revoke_all' \
             (every login key is revoked); there is no default",
        )),
    }
}

/// Validated core options plus the host and port that still need resolving.
pub(crate) struct PreparedConnect {
    pub(crate) host: String,
    pub(crate) port: u16,
    pub(crate) core_opts: core::ConnectOptions,
}

impl ConnectOptions {
    /// Synchronous half of every `host:port` SCRAM connect: protects the
    /// password first, then validates and converts the rest.
    pub(crate) fn prepare(self) -> Result<PreparedConnect> {
        let (password, port) =
            secrets::protect_before(self.password.into_bytes(), || checked_port(self.port))?;
        let trusted_pin = optional_pin(self.trusted_pin)?;
        let core_opts = core::ConnectOptions {
            // Filled in by the caller from host:port — never used as is.
            addr: unresolved_addr(),
            server_name: self.server_name,
            username: self.username,
            password,
            accept_new_host: self.accept_new_host.unwrap_or(false),
            trusted_pin,
            connect_timeout: millis(self.connect_timeout_ms),
            handshake_timeout: millis(self.handshake_timeout_ms),
            request_timeout: millis(self.request_timeout_ms),
        };
        Ok(PreparedConnect {
            host: self.host,
            port,
            core_opts,
        })
    }
}

pub(crate) type SharedState = State<core::Client>;

// --------------------------------------------------------------------------
// Client wrapper — holds the connected core::Client behind an async RwLock
// so that close() can `take()` it (since core::Client::close consumes self)
// while shared read guards let requests multiplex.
// --------------------------------------------------------------------------

/// Connected, authenticated client (password or key login over TLS /
/// WebSocket / plain loopback / local IPC).
#[napi]
pub struct ShamirClient {
    inner: SharedState,
    shutdown: watch::Sender<bool>,
    /// Cached at connect time so JS callers can read it without the
    /// async lock — useful for persisting the TOFU pin.
    pin: [u8; 32],
    session_id: Snapshot<Vec<u8>>,
    expires_at_ns: u64,
    /// Cached at connect time: the terminal per-request deadline — bounds
    /// each JS call (lock wait + write + response wait) from the moment it
    /// starts (RV-CLIENT-NODE-1CFB3796). `None` = unbounded (prior behaviour).
    request_timeout: Option<Duration>,
}

/// Wrap a freshly connected core client, caching everything JS reads
/// synchronously.
pub(crate) fn from_core(client: core::Client, request_timeout: Option<Duration>) -> ShamirClient {
    let pin = client.server_pub_key_pin();
    let session_id = client.session_id().to_vec();
    let expires_at_ns = client.expires_at_ns();
    let (shutdown, _) = watch::channel(false);

    ShamirClient {
        inner: Arc::new(RwLock::new(Some(client))),
        shutdown,
        pin,
        session_id: Snapshot::new(session_id),
        expires_at_ns,
        request_timeout,
    }
}

#[napi]
impl ShamirClient {
    /// Run the full TCP→TLS→SCRAM handshake; resolves to a connected
    /// client.
    #[napi]
    pub fn connect<'env>(
        env: &'env Env,
        opts: ConnectOptions,
    ) -> Result<PromiseRaw<'env, ShamirClient>> {
        let PreparedConnect {
            host,
            port,
            core_opts,
        } = opts.prepare()?;
        let req_timeout = core_opts.request_timeout;
        // Single production hostname path: resolution + connect live in the
        // core (`connect_host`); the Node layer parses nothing.
        env.spawn_future(async move {
            let client = core::Client::connect_host(&host, port, core_opts)
                .await
                .map_err(infra_error)?;
            Ok(from_core(client, req_timeout))
        })
    }

    /// Same as `connect` over the native WebSocket listener. Only the first
    /// resolved address of `host` is tried.
    #[napi]
    pub fn connect_ws<'env>(
        env: &'env Env,
        opts: ConnectOptions,
    ) -> Result<PromiseRaw<'env, ShamirClient>> {
        connect_variants::connect_ws(env, opts)
    }

    /// SCRAM over plain TCP; the core refuses non-loopback addresses.
    #[napi]
    pub fn connect_plain<'env>(
        env: &'env Env,
        opts: ConnectPlainOptions,
    ) -> Result<PromiseRaw<'env, ShamirClient>> {
        connect_variants::connect_plain(env, opts)
    }

    /// SCRAM over a Unix domain socket or Windows named pipe.
    #[napi]
    pub fn connect_local<'env>(
        env: &'env Env,
        opts: ConnectLocalOptions,
    ) -> Result<PromiseRaw<'env, ShamirClient>> {
        connect_variants::connect_local(env, opts)
    }

    /// Log in with an enrolled Ed25519 key over TLS.
    #[napi]
    pub fn connect_key<'env>(
        env: &'env Env,
        opts: ConnectKeyOptions,
    ) -> Result<PromiseRaw<'env, ShamirClient>> {
        connect_variants::connect_key(env, opts)
    }

    /// Log in with an enrolled Ed25519 key over the native WebSocket listener.
    #[napi]
    pub fn connect_key_ws<'env>(
        env: &'env Env,
        opts: ConnectKeyOptions,
    ) -> Result<PromiseRaw<'env, ShamirClient>> {
        connect_variants::connect_key_ws(env, opts)
    }

    /// Log in with an enrolled Ed25519 key over plain loopback TCP.
    #[napi]
    pub fn connect_key_plain<'env>(
        env: &'env Env,
        opts: ConnectKeyPlainOptions,
    ) -> Result<PromiseRaw<'env, ShamirClient>> {
        connect_variants::connect_key_plain(env, opts)
    }

    /// Log in with an enrolled Ed25519 key over local IPC.
    #[napi]
    pub fn connect_key_local<'env>(
        env: &'env Env,
        opts: ConnectKeyLocalOptions,
    ) -> Result<PromiseRaw<'env, ShamirClient>> {
        connect_variants::connect_key_local(env, opts)
    }

    /// Session over the browser-profile WebSocket listener (`kind: ws`,
    /// `profile: tls_no_export`, path `/shamir/v1/browser`, binding 0x02).
    /// The listener refuses upgrades whose `Origin` is not allowlisted; TLS
    /// trusts WebPKI roots or `caPem`, and the Ed25519 TOFU-pin dance
    /// applies on top.
    #[napi]
    pub fn connect_ws_browser<'env>(
        env: &'env Env,
        opts: ConnectWsBrowserOptions,
    ) -> Result<PromiseRaw<'env, ShamirClient>> {
        connect_variants::connect_ws_browser(env, opts)
    }

    /// Continue this session on a new TLS connection without a password.
    /// The resolved client replaces this one: the old connection stops
    /// serving requests, but still has to be closed. The new connection must
    /// have the same channel binding as this one.
    #[napi]
    pub fn reconnect<'env>(
        &self,
        env: &'env Env,
        opts: ReconnectOptions,
    ) -> Result<PromiseRaw<'env, ShamirClient>> {
        connect_variants::reconnect(env, self, opts)
    }

    /// Same as `reconnect` over the native WebSocket listener.
    #[napi]
    pub fn reconnect_ws<'env>(
        &self,
        env: &'env Env,
        opts: ReconnectOptions,
    ) -> Result<PromiseRaw<'env, ShamirClient>> {
        connect_variants::reconnect_ws(env, self, opts)
    }

    /// Same as `reconnect` over plain loopback TCP.
    #[napi]
    pub fn reconnect_plain<'env>(
        &self,
        env: &'env Env,
        opts: ReconnectPlainOptions,
    ) -> Result<PromiseRaw<'env, ShamirClient>> {
        connect_variants::reconnect_plain(env, self, opts)
    }

    /// Same as `reconnect` over local IPC.
    #[napi]
    pub fn reconnect_local<'env>(
        &self,
        env: &'env Env,
        opts: ReconnectLocalOptions,
    ) -> Result<PromiseRaw<'env, ShamirClient>> {
        connect_variants::reconnect_local(env, self, opts)
    }

    /// `SHA256(server_ed25519_pub_key)` — persist this and pass back
    /// as `trustedPin` on subsequent connections.
    #[napi]
    pub fn server_pub_key_pin(&self) -> Buffer {
        Buffer::from(self.pin.to_vec())
    }

    /// 32-byte session id assigned by the server; empty after close.
    #[napi]
    pub fn session_id(&self) -> Buffer {
        self.session_id
            .get()
            .map_or_else(|| Buffer::from(Vec::new()), |id| Buffer::from(id.to_vec()))
    }

    /// Absolute session expiry (unix nanoseconds). Returned as `BigInt`
    /// in JS because nanoseconds since epoch overflow `Number`.
    #[napi]
    pub fn expires_at_ns(&self) -> BigInt {
        BigInt::from(self.expires_at_ns)
    }

    /// Open the REST session for `authority`, the `host[:port]` of the
    /// server's REST listener. Its certificate is the one this connection
    /// names; `caPem` trusts that CA instead, for a proxy in front.
    #[napi]
    pub fn open_rest_session<'env>(
        &self,
        env: &'env Env,
        authority: String,
        ca_pem: Option<String>,
    ) -> Result<PromiseRaw<'env, RestSession>> {
        let trust = ca_pem
            .map(|pem| core::WssTrust::pem(pem.as_bytes()))
            .transpose()
            .map_err(infra_error)?;
        let (state, mut shutdown, deadline, timeout) = self.request_parts();
        let closed = self.shutdown.subscribe();
        env.spawn_future(async move {
            let session = run_request(&state, &mut shutdown, deadline, timeout, |client| {
                Box::pin(async move { client.open_rest_session(&authority).await })
            })
            .await?
            .map_err(infra_error)?;
            let session = match trust {
                Some(trust) => session.with_trust(&trust).map_err(infra_error)?,
                None => session,
            };
            Ok(RestSession::new(session, state, closed, timeout))
        })
    }

    /// Health check.
    #[napi(ts_return_type = "Promise<void>")]
    pub fn ping<'env>(&self, env: &'env Env) -> Result<PromiseRaw<'env, ()>> {
        let (state, mut shutdown, deadline, timeout) = self.request_parts();
        env.spawn_future(async move {
            let result: std::result::Result<(), core::ClientError> =
                run_request(&state, &mut shutdown, deadline, timeout, |client| {
                    Box::pin(client.ping())
                })
                .await?;
            result.map_err(infra_error)
        })
    }

    /// Execute a numeric `BatchRequest` (field ids, op slots) against the
    /// named database. Resolves to a numeric `DbResponse`: `Batch` on success,
    /// `Error` on a database refusal. The JS wrapper turns names into ids and
    /// back.
    #[napi]
    pub fn execute<'env>(
        &self,
        env: &'env Env,
        db: String,
        batch: Buffer,
    ) -> Result<PromiseRaw<'env, Buffer>> {
        let (state, mut shutdown, deadline, timeout) = self.request_parts();
        // Owned snapshot before dispatch: JS may mutate the Buffer after
        // this call returns but before the worker reads it (067017c8).
        let batch = snapshot_bytes(&batch);
        env.spawn_future(async move {
            // Strict numeric acceptor: the FFI boundary admits the numeric
            // grammar only — no named decode, no sniff fallback (FK1 §D).
            let request: core::BatchRequest = wire_decode(&batch)
                .map_err(|error| Error::from_reason(format!("invalid batch payload: {error}")))?;
            let plans = value_plans(&request);
            let result: std::result::Result<core::BatchResponse, core::ClientError> =
                run_request(&state, &mut shutdown, deadline, timeout, |client| {
                    Box::pin(async move { client.execute(&db, request).await })
                })
                .await?;
            match result {
                Ok(response) => encode_batch_reply(response, &plans)
                    .map(Buffer::from)
                    .map_err(|error| Error::from_reason(format!("encode response: {error}"))),
                Err(core::ClientError::Db {
                    code,
                    message,
                    fault,
                }) => encode_db_error(code, message, fault),
                Err(error) => Err(infra_error(error)),
            }
        })
    }

    /// Privileged replication pull-API (REPLICATION §5). Takes the numeric
    /// bytes of a `ReplRequest`, resolves to those of a `ReplResponse`. The
    /// session must hold the `replicator` role (or be superuser).
    #[napi]
    pub fn repl<'env>(&self, env: &'env Env, req: Buffer) -> Result<PromiseRaw<'env, Buffer>> {
        let deadline = self.request_deadline();
        let timeout = self.request_timeout;
        // Owned snapshot before dispatch (067017c8): the caller's Buffer is
        // copied synchronously on the JS thread before the worker reads it.
        let req = snapshot_bytes(&req);
        let state = Arc::clone(&self.inner);
        let mut shutdown = self.shutdown.subscribe();
        env.spawn_future(async move {
            // Sanctioned FFI boundary: deserialize caller-supplied wire bytes,
            // rather than constructing a query in the binding. Strict numeric
            // acceptor — no named decode, no sniff fallback (FK1 §D).
            let request: ReplRequest = wire_decode(&req)
                .map_err(|error| Error::from_reason(format!("invalid repl payload: {error}")))?;
            let result = run_request(&state, &mut shutdown, deadline, timeout, |client| {
                Box::pin(async move { client.repl(request).await })
            })
            .await?;
            match result {
                Ok(response) => encode_wire_buffer(&response, "encode repl response"),
                Err(core::ClientError::Db {
                    code,
                    message,
                    fault,
                }) => encode_db_error(code, message, fault),
                Err(error) => Err(infra_error(error)),
            }
        })
    }

    /// Create a new SCRAM-authenticatable user. Requires the current
    /// session to belong to a superuser. Returns the stable 16-byte
    /// `user_id` as a Buffer.
    #[napi]
    pub fn create_scram_user<'env>(
        &self,
        env: &'env Env,
        name: String,
        password: String,
        roles: Vec<String>,
    ) -> Result<PromiseRaw<'env, Buffer>> {
        let password = secrets::protect(password);
        let deadline = self.request_deadline();
        let timeout = self.request_timeout;
        let state = Arc::clone(&self.inner);
        let mut shutdown = self.shutdown.subscribe();
        env.spawn_future(async move {
            let result = run_request(&state, &mut shutdown, deadline, timeout, |client| {
                Box::pin(async move { client.create_scram_user(&name, password, roles).await })
            })
            .await?;
            match result {
                Ok(user_id) => Ok(Buffer::from(user_id)),
                Err(core::ClientError::Db {
                    code,
                    message,
                    fault,
                }) => encode_db_error(code, message, fault),
                Err(error) => Err(infra_error(error)),
            }
        })
    }

    /// Grant or revoke the `replicator` role on an existing SCRAM user via
    /// the dedicated `SetReplicator` wire op (the `replicator` pseudo-role is
    /// reserved — it cannot be attached through `create_scram_user`'s generic
    /// `roles` array). Requires the current session to belong to a superuser.
    ///
    /// Domain-level DB errors (e.g. `permission_denied`, `hmac_required`,
    /// `not_found`) surface through the same `DbResponse::Error`-marker
    /// convention as `create_scram_user` / `repl` — the JS wrapper decodes the
    /// returned `Buffer` and throws a typed `ShamirDbError`.
    #[napi]
    pub fn set_replicator<'env>(
        &self,
        env: &'env Env,
        user: String,
        on: bool,
    ) -> Result<PromiseRaw<'env, Buffer>> {
        let deadline = self.request_deadline();
        let timeout = self.request_timeout;
        let user_for_echo = user.clone();
        let state = Arc::clone(&self.inner);
        let mut shutdown = self.shutdown.subscribe();
        env.spawn_future(async move {
            let result = run_request(&state, &mut shutdown, deadline, timeout, |client| {
                Box::pin(async move { client.set_replicator(&user, on).await })
            })
            .await?;
            match result {
                Ok(()) => {
                    let resp = DbResponse::ReplicatorSet {
                        user: user_for_echo,
                        on,
                    };
                    let bytes = encode_wire_buffer(&resp, "encode set_replicator response")?;
                    Ok(bytes)
                }
                Err(core::ClientError::Db {
                    code,
                    message,
                    fault,
                }) => encode_db_error(code, message, fault),
                Err(error) => Err(infra_error(error)),
            }
        })
    }

    /// Change the password of this session's account. `activeKeys` is
    /// `'keep_active'` (the login keys stay usable) or `'revoke_all'` (every
    /// login key is revoked); there is no default. On success the server has
    /// ended every session of the account, this one included: log in again
    /// with the new password. JavaScript strings cannot be wiped; only the
    /// native copies are.
    #[napi]
    pub fn change_password<'env>(
        &self,
        env: &'env Env,
        old_password: String,
        new_password: String,
        active_keys: String,
    ) -> Result<PromiseRaw<'env, Buffer>> {
        let old_password = secrets::protect(old_password.into_bytes());
        let new_password = secrets::protect(new_password.into_bytes());
        // Refused here, before anything is sent.
        let active_keys = active_keys_choice(&active_keys)?;
        let deadline = self.request_deadline();
        let timeout = self.request_timeout;
        let state = Arc::clone(&self.inner);
        let mut shutdown = self.shutdown.subscribe();
        env.spawn_future(async move {
            let result = run_request(&state, &mut shutdown, deadline, timeout, |client| {
                Box::pin(async move {
                    client
                        .change_password(old_password, new_password, active_keys)
                        .await
                })
            })
            .await?;
            match result {
                Ok(()) => encode_wire_buffer(
                    &DbResponse::ChangePasswordOk,
                    "encode change_password response",
                ),
                Err(core::ClientError::Db {
                    code,
                    message,
                    fault,
                }) => encode_db_error(code, message, fault),
                Err(error) => Err(infra_error(error)),
            }
        })
    }

    /// End this session on the server (with `otherSessions` every other
    /// session of the account too), then forget it: the native client with
    /// its holder key and session secrets is dropped, even when the server
    /// does not confirm. The connection is closed. Resolves to the numeric
    /// `SessionsEnded` reply.
    #[napi]
    pub fn logout<'env>(
        &mut self,
        env: &'env Env,
        other_sessions: bool,
    ) -> Result<PromiseRaw<'env, Buffer>> {
        let deadline = self.request_deadline();
        self.shutdown.send_replace(true);
        self.session_id.clear();
        let timeout = self.request_timeout;
        let state = Arc::clone(&self.inner);
        env.spawn_future(async move {
            let ending = async move {
                let client = { state.write().await.take() };
                match client {
                    Some(client) => client.logout(other_sessions).await.map(Some),
                    None => Ok(None),
                }
            };
            match core::bound_until(deadline, ending).await {
                Ok(Some(Ok(Some(count)))) => encode_sessions_ended(count),
                Ok(Some(Ok(None))) => Err(Error::from_reason("client closed")),
                Ok(Some(Err(core::ClientError::Db {
                    code,
                    message,
                    fault,
                }))) => encode_db_error(code, message, fault),
                Ok(Some(Err(error))) => Err(infra_error(error)),
                Ok(None) => Err(request_timeout_error(timeout)),
                Err(error) => Err(infra_error(error)),
            }
        })
    }

    /// End the sessions of `user`: all of them, or with `session` the one that
    /// `ListActivity` shows with that `session_handle`. Requires a superuser
    /// session. Resolves to the numeric `SessionsEnded` reply.
    #[napi]
    pub fn kick_sessions<'env>(
        &self,
        env: &'env Env,
        user: String,
        session: Option<BigInt>,
    ) -> Result<PromiseRaw<'env, Buffer>> {
        let session = session.map(session_handle).transpose()?;
        let (state, mut shutdown, deadline, timeout) = self.request_parts();
        env.spawn_future(async move {
            let result = run_request(&state, &mut shutdown, deadline, timeout, |client| {
                Box::pin(async move { client.kick_sessions(&user, session).await })
            })
            .await?;
            match result {
                Ok(count) => encode_sessions_ended(count),
                Err(core::ClientError::Db {
                    code,
                    message,
                    fault,
                }) => encode_db_error(code, message, fault),
                Err(error) => Err(infra_error(error)),
            }
        })
    }

    /// Close the TLS write half cleanly. Idempotent — second call is
    /// a no-op.
    #[napi(ts_return_type = "Promise<void>")]
    pub fn close<'env>(&mut self, env: &'env Env) -> Result<PromiseRaw<'env, ()>> {
        let deadline = self.request_deadline();
        self.shutdown.send_replace(true);
        self.session_id.clear();
        let timeout = self.request_timeout;
        let state = Arc::clone(&self.inner);
        env.spawn_future(async move {
            let closing = async move {
                let client = { state.write().await.take() };
                if let Some(client) = client {
                    client.close().await;
                }
                Ok::<(), core::ClientError>(())
            };
            match core::bound_until(deadline, closing).await {
                Ok(Some(Ok(()))) => Ok(()),
                Ok(Some(Err(error))) => Err(infra_error(error)),
                Ok(None) => Err(request_timeout_error(timeout)),
                Err(error) => Err(infra_error(error)),
            }
        })
    }
}

/// The session handle of `kickSessions`, refused unless it is a u64.
fn session_handle(value: BigInt) -> Result<u64> {
    match value.get_u64() {
        (_, handle, true) => Ok(handle),
        _ => Err(Error::from_reason(
            "session must be an unsigned 64-bit integer",
        )),
    }
}

fn encode_sessions_ended(count: u32) -> Result<Buffer> {
    encode_wire_buffer(
        &DbResponse::SessionsEnded(SessionsEnded { count }),
        "encode sessions_ended response",
    )
}

impl ShamirClient {
    /// Shared-request-state parts, captured before dispatch (105a725d).
    pub(crate) fn request_parts(
        &self,
    ) -> (
        SharedState,
        watch::Receiver<bool>,
        Option<tokio::time::Instant>,
        Option<Duration>,
    ) {
        (
            Arc::clone(&self.inner),
            self.shutdown.subscribe(),
            self.request_deadline(),
            self.request_timeout,
        )
    }

    /// Absolute per-request deadline, captured at the FIRST statement of
    /// every async method so the budget covers decoding, the client-mutex
    /// wait, the write and the response wait (RV-CLIENT-NODE-1CFB3796).
    fn request_deadline(&self) -> Option<tokio::time::Instant> {
        self.request_timeout
            .map(|d| tokio::time::Instant::now() + d)
    }
}
