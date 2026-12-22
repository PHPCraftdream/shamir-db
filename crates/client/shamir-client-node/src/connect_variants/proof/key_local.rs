use napi::bindgen_prelude::*;

use shamir_client as core;

use crate::client::{from_core, ShamirClient};
use crate::connect_variants::ConnectKeyLocalOptions;
use crate::secrets;
use crate::{bounded, copy_pin, copy_seed, infra_error, millis};

/// `ShamirClient.connectKeyLocal`: dial and login run under one handshake
/// budget; there is no DNS.
pub(crate) fn connect_key_local(
    env: &Env,
    opts: ConnectKeyLocalOptions,
) -> Result<PromiseRaw<'_, ShamirClient>> {
    let (seed, trusted_pin) = secrets::protect_before(copy_seed(&opts.private_key)?, || {
        copy_pin(&opts.trusted_pin)
    })?;
    let budget = millis(opts.handshake_timeout_ms);
    let req_timeout = millis(opts.request_timeout_ms);
    let core_opts = core::KeyLocalOptions {
        canonical_authority: opts.authority.unwrap_or_else(|| opts.addr.clone()),
        addr: opts.addr,
        username: opts.username,
        kid: opts.kid,
        credential: core::CredentialKey::from_seed(*seed),
        trusted_pin,
        origin: None,
        connect_timeout: millis(opts.connect_timeout_ms),
        request_timeout: req_timeout,
    };
    env.spawn_future(async move {
        let client = bounded(
            budget,
            "key login",
            core::Client::connect_key_local(core_opts),
        )
        .await
        .map_err(infra_error)?;
        Ok(from_core(client, req_timeout))
    })
}
