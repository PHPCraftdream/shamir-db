//! `RestSession` — the REST session of a connected client.

use std::sync::Arc;
use std::time::Duration;

use napi::bindgen_prelude::*;
use napi_derive::napi;
use tokio::sync::watch;

use shamir_client as core;
use shamir_query_types::wire::codec::wire_decode;

use super::batch_reply::{encode_batch_reply, value_plans};
use crate::client::SharedState;
use crate::{error_reply, infra_error, run_request, snapshot_bytes};

/// REST session of a connected client: `ping` and stateless batches over
/// HTTPS. It ends with the connection that opened it.
#[napi]
pub struct RestSession {
    session: Arc<core::RestSession>,
    state: SharedState,
    closed: watch::Receiver<bool>,
    request_timeout: Option<Duration>,
}

impl RestSession {
    pub(crate) fn new(
        session: core::RestSession,
        state: SharedState,
        closed: watch::Receiver<bool>,
        request_timeout: Option<Duration>,
    ) -> Self {
        Self {
            session: Arc::new(session),
            state,
            closed,
            request_timeout,
        }
    }
}

#[napi]
impl RestSession {
    /// `GET /shamir/v1/ping` on the REST listener.
    #[napi(ts_return_type = "Promise<void>")]
    pub fn ping<'env>(&self, env: &'env Env) -> Result<PromiseRaw<'env, ()>> {
        let session = Arc::clone(&self.session);
        env.spawn_future(async move { session.ping().await.map_err(infra_error) })
    }

    /// Execute a numeric `BatchRequest` over `POST /shamir/v1/request`; the
    /// reply is that of `ShamirClient.execute`. A lost reply fails with
    /// `rest_unknown_outcome` and is never resent.
    #[napi]
    pub fn execute<'env>(
        &self,
        env: &'env Env,
        db: String,
        batch: Buffer,
    ) -> Result<PromiseRaw<'env, Buffer>> {
        let session = Arc::clone(&self.session);
        let state = Arc::clone(&self.state);
        let mut closed = self.closed.clone();
        let configured = self.request_timeout;
        let started = tokio::time::Instant::now();
        let batch = snapshot_bytes(&batch);
        env.spawn_future(async move {
            let request: core::BatchRequest = wire_decode(&batch)
                .map_err(|error| Error::from_reason(format!("invalid batch payload: {error}")))?;
            let plans = value_plans(&request);
            let timeout = core::batch_deadline(configured, &request);
            let deadline = timeout.map(|d| started + d);
            let result: std::result::Result<core::BatchResponse, core::ClientError> =
                run_request(&state, &mut closed, deadline, timeout, |client| {
                    Box::pin(async move { session.execute_as_built(client, &db, request).await })
                })
                .await?;
            match result {
                Ok(response) => encode_batch_reply(response, &plans)
                    .map(Buffer::from)
                    .map_err(|error| Error::from_reason(format!("encode response: {error}"))),
                Err(error) => error_reply(error),
            }
        })
    }
}
