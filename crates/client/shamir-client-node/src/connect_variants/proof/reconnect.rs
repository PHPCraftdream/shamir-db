use std::time::Duration;

use napi::bindgen_prelude::*;
use tokio::sync::watch;

use shamir_client as core;

use crate::client::{from_core, ShamirClient, SharedState};
use crate::connect_variants::{
    browser_trust, ReconnectLocalOptions, ReconnectOptions, ReconnectPlainOptions,
    ReconnectWsBrowserOptions,
};
use crate::{
    bounded, checked_port, handshake_budget, infra_error, millis, run_request, unresolved_addr,
    ClientFuture,
};

/// Run one reconnect over the live core client. Closing the client while the
/// reconnect is in flight cancels it like any other request.
fn spawn_reconnect<F>(
    env: &Env,
    state: SharedState,
    mut shutdown: watch::Receiver<bool>,
    request_timeout: Option<Duration>,
    operation: F,
) -> Result<PromiseRaw<'_, ShamirClient>>
where
    F: for<'a> FnOnce(&'a core::Client) -> ClientFuture<'a, core::Client> + Send + 'static,
{
    env.spawn_future(async move {
        let lost = core::LostOutcome::Unknown;
        let client = run_request(&state, &mut shutdown, None, None, lost, operation)
            .await?
            .map_err(infra_error)?;
        Ok(from_core(client, request_timeout))
    })
}

enum ReconnectTransport {
    Tls,
    Ws,
    Plain,
    WsBrowser(core::WssTrust),
}

/// DNS and the core reconnect run under ONE handshake budget.
fn reconnect_host<'env>(
    env: &'env Env,
    client: &ShamirClient,
    opts: ReconnectOptions,
    transport: ReconnectTransport,
) -> Result<PromiseRaw<'env, ShamirClient>> {
    let port = checked_port(opts.port)?;
    let budget = handshake_budget(millis(opts.handshake_timeout_ms));
    let (state, shutdown, _, _) = client.request_parts();
    let inherited = client.configured_timeout();
    let request_timeout = millis(opts.request_timeout_ms).or(inherited);
    let host = opts.host;
    let mut core_opts = core::ReconnectOptions {
        addr: unresolved_addr(),
        server_name: opts.server_name,
        connect_timeout: millis(opts.connect_timeout_ms),
        // `budget` below bounds DNS and the reconnect together.
        handshake_timeout: Some(Duration::ZERO),
        request_timeout,
    };
    spawn_reconnect(env, state, shutdown, request_timeout, move |client| {
        Box::pin(async move {
            let reconnected = async move {
                core_opts.addr = core::resolve_host(&host, port).await?;
                match transport {
                    ReconnectTransport::Tls => client.reconnect(core_opts).await,
                    ReconnectTransport::Ws => client.reconnect_ws(core_opts).await,
                    ReconnectTransport::Plain => client.reconnect_plain(core_opts).await,
                    ReconnectTransport::WsBrowser(trust) => {
                        client.reconnect_ws_browser(core_opts, trust).await
                    }
                }
            };
            bounded(budget, "reconnect", reconnected).await
        })
    })
}

/// `client.reconnect`.
pub(crate) fn reconnect<'env>(
    env: &'env Env,
    client: &ShamirClient,
    opts: ReconnectOptions,
) -> Result<PromiseRaw<'env, ShamirClient>> {
    reconnect_host(env, client, opts, ReconnectTransport::Tls)
}

/// `client.reconnectWs`.
pub(crate) fn reconnect_ws<'env>(
    env: &'env Env,
    client: &ShamirClient,
    opts: ReconnectOptions,
) -> Result<PromiseRaw<'env, ShamirClient>> {
    reconnect_host(env, client, opts, ReconnectTransport::Ws)
}

/// `client.reconnectPlain`.
pub(crate) fn reconnect_plain<'env>(
    env: &'env Env,
    client: &ShamirClient,
    opts: ReconnectPlainOptions,
) -> Result<PromiseRaw<'env, ShamirClient>> {
    let opts = ReconnectOptions {
        host: opts.host,
        port: opts.port,
        // Plain TCP has no TLS, so the core ignores the server name.
        server_name: String::new(),
        connect_timeout_ms: opts.connect_timeout_ms,
        handshake_timeout_ms: opts.handshake_timeout_ms,
        request_timeout_ms: opts.request_timeout_ms,
    };
    reconnect_host(env, client, opts, ReconnectTransport::Plain)
}

/// `client.reconnectWsBrowser`.
pub(crate) fn reconnect_ws_browser<'env>(
    env: &'env Env,
    client: &ShamirClient,
    opts: ReconnectWsBrowserOptions,
) -> Result<PromiseRaw<'env, ShamirClient>> {
    let transport = ReconnectTransport::WsBrowser(browser_trust(opts.ca_pem.as_deref())?);
    let opts = ReconnectOptions {
        host: opts.host,
        port: opts.port,
        server_name: opts.server_name,
        connect_timeout_ms: opts.connect_timeout_ms,
        handshake_timeout_ms: opts.handshake_timeout_ms,
        request_timeout_ms: opts.request_timeout_ms,
    };
    reconnect_host(env, client, opts, transport)
}

/// `client.reconnectLocal`; there is no DNS.
pub(crate) fn reconnect_local<'env>(
    env: &'env Env,
    client: &ShamirClient,
    opts: ReconnectLocalOptions,
) -> Result<PromiseRaw<'env, ShamirClient>> {
    let (state, shutdown, _, _) = client.request_parts();
    let inherited = client.configured_timeout();
    let request_timeout = millis(opts.request_timeout_ms).or(inherited);
    let core_opts = core::ReconnectLocalOptions {
        addr: opts.addr,
        connect_timeout: millis(opts.connect_timeout_ms),
        handshake_timeout: millis(opts.handshake_timeout_ms),
        request_timeout,
    };
    spawn_reconnect(env, state, shutdown, request_timeout, move |client| {
        Box::pin(async move { client.reconnect_local(core_opts).await })
    })
}
