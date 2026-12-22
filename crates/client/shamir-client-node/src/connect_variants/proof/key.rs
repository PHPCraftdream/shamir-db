use napi::bindgen_prelude::*;

use shamir_client as core;

use crate::client::{from_core, ShamirClient};
use crate::connect_variants::{ConnectKeyOptions, ConnectKeyPlainOptions};
use crate::secrets;
use crate::{bounded, checked_port, copy_pin, copy_seed, infra_error, millis, unresolved_addr};

#[derive(Clone, Copy)]
enum KeyTransport {
    Tls,
    Ws,
    Plain,
}

/// `ShamirClient.connectKey`.
pub(crate) fn connect_key(
    env: &Env,
    opts: ConnectKeyOptions,
) -> Result<PromiseRaw<'_, ShamirClient>> {
    login(env, opts, KeyTransport::Tls)
}

/// `ShamirClient.connectKeyWs`.
pub(crate) fn connect_key_ws(
    env: &Env,
    opts: ConnectKeyOptions,
) -> Result<PromiseRaw<'_, ShamirClient>> {
    login(env, opts, KeyTransport::Ws)
}

/// `ShamirClient.connectKeyPlain`.
pub(crate) fn connect_key_plain(
    env: &Env,
    opts: ConnectKeyPlainOptions,
) -> Result<PromiseRaw<'_, ShamirClient>> {
    let opts = ConnectKeyOptions {
        host: opts.host,
        port: opts.port,
        // Plain TCP has no TLS, so the core ignores the server name.
        server_name: String::new(),
        username: opts.username,
        kid: opts.kid,
        private_key: opts.private_key,
        trusted_pin: opts.trusted_pin,
        authority: opts.authority,
        connect_timeout_ms: opts.connect_timeout_ms,
        handshake_timeout_ms: opts.handshake_timeout_ms,
        request_timeout_ms: opts.request_timeout_ms,
    };
    login(env, opts, KeyTransport::Plain)
}

/// Shared key-login body; DNS and the core login run under ONE handshake
/// budget.
fn login(
    env: &Env,
    opts: ConnectKeyOptions,
    transport: KeyTransport,
) -> Result<PromiseRaw<'_, ShamirClient>> {
    let (seed, (port, trusted_pin)) =
        secrets::protect_before(copy_seed(&opts.private_key)?, || {
            Ok::<_, Error>((checked_port(opts.port)?, copy_pin(&opts.trusted_pin)?))
        })?;
    let budget = millis(opts.handshake_timeout_ms);
    let req_timeout = millis(opts.request_timeout_ms);
    let host = opts.host;
    // Default: the host and port the caller dials.
    let authority = opts
        .authority
        .unwrap_or_else(|| core::canonical_authority(&host, port));
    let mut core_opts = core::KeyConnectOptions {
        addr: unresolved_addr(),
        server_name: opts.server_name,
        username: opts.username,
        kid: opts.kid,
        credential: core::CredentialKey::from_seed(*seed),
        trusted_pin,
        canonical_authority: authority,
        origin: None,
        connect_timeout: millis(opts.connect_timeout_ms),
        handshake_timeout: None,
        request_timeout: req_timeout,
    };
    env.spawn_future(async move {
        let connected = async move {
            core_opts.addr = core::resolve_host(&host, port).await?;
            match transport {
                KeyTransport::Tls => core::Client::connect_key(core_opts).await,
                KeyTransport::Ws => core::Client::connect_key_ws(core_opts).await,
                KeyTransport::Plain => core::Client::connect_key_plain(core_opts).await,
            }
        };
        let client = bounded(budget, "key login", connected)
            .await
            .map_err(infra_error)?;
        Ok(from_core(client, req_timeout))
    })
}
