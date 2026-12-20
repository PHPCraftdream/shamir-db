//! HTTP/1.1 server transport for session-authenticated WebSocket traffic.

/// Shared request-body byte budget and reservations.
pub mod budget;
/// Listener configuration and endpoint limits.
pub mod config;
/// HTTP request framing validation.
pub mod framing;
/// Authentication and connection-admission interfaces.
pub mod gate;
/// HTTP connection acceptance and serving.
pub mod server;
#[cfg(test)]
mod tests;

pub use budget::{BodyBudget, BodyReservation};
pub use config::{
    Endpoint, EndpointSet, ForbiddenBodyFn, GateDenialResponse, HttpLimits, HttpServerConfig,
};
pub use gate::{AuthHeader, ConnAdmission, GateDecision, PeerInfo, RequestMetadata, TokenGate};
pub use server::accept::{serve, serve_with_routes, serve_with_ws, ServeError};
pub use server::routes::ws::{
    HeadOk, UpgradeHead, UpgradedIo, WsAdmission, WsReject, WsRoute, WsUpgrade,
};
pub use server::routes::RouteServices;
