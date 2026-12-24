//! Liveness answers while the server is still booting.
//!
//! Recovery can take long; a supervisor that gets "connection refused" for
//! that time restarts the server and recovery begins again.

use std::net::SocketAddr;

use axum::http::{header, StatusCode};
use axum::routing::get;
use axum::Router;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

/// `/healthz` answers 200, `/readyz` and `/metrics` 503, until [`Self::stop`].
pub struct BootProbe {
    bound_addr: SocketAddr,
    task: Option<JoinHandle<()>>,
}

impl BootProbe {
    pub async fn spawn(addr: SocketAddr) -> std::io::Result<Self> {
        let listener = TcpListener::bind(addr).await?;
        let bound_addr = listener.local_addr()?;
        // `close`: no connection may outlive the probe and keep saying 503.
        let not_ready = || async {
            (
                StatusCode::SERVICE_UNAVAILABLE,
                [(header::CONNECTION, "close")],
                "not ready\n",
            )
        };
        let app = Router::new()
            .route(
                "/healthz",
                get(|| async { ([(header::CONNECTION, "close")], "ok\n") }),
            )
            .route("/readyz", get(not_ready))
            .route("/metrics", get(not_ready));
        let task = tokio::spawn(async move {
            if let Err(e) = axum::serve(listener, app).await {
                tracing::warn!(error = %e, "boot probe exited with error");
            }
        });
        Ok(Self {
            bound_addr,
            task: Some(task),
        })
    }

    pub fn bound_addr(&self) -> SocketAddr {
        self.bound_addr
    }

    /// Returns once the port is free again.
    pub async fn stop(mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
            let _ = task.await;
        }
    }
}

impl Drop for BootProbe {
    fn drop(&mut self) {
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}
