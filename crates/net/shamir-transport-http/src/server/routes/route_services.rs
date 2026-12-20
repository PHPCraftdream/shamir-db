//! Optional service bundles for HTTP listener routes.

use std::sync::Arc;

/// WebSocket hook installed on an HTTP listener.
pub struct RouteServices<W> {
    /// WebSocket upgrade implementation.
    pub ws: Arc<W>,
}
