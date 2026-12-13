//! Immutable wire-emission profile of one subscription bridge (report 451
//! §3.4): the `{ack, inner, outer}` codec triple snapshotted at subscribe
//! time. The selection value is the only switch — no handshake, no
//! negotiation, no probe; a Named request always selects the legacy triple
//! and nothing outside the (lane-4) cohort selector may build a numeric
//! profile in production.

use shamir_query_types::wire::preflight::BodyCodec;

/// Wire codecs of one activated subscription, immutable for the bridge's
/// whole lifetime.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct BridgeProfile {
    /// The DB reply (ack) codec of the originating request. The bridge never
    /// serializes the ack itself; recording it keeps this snapshot the single
    /// source of the request's codec choice.
    pub ack: BodyCodec,
    /// Codec of the push `data` bin (the inner payload; numeric means the
    /// tagged `SubscriptionData` root).
    pub inner: BodyCodec,
    /// Codec of the outer push frame (numeric means the `SubscriptionPush`
    /// struct root for all five kinds).
    pub outer: BodyCodec,
}

impl BridgeProfile {
    /// The legacy named triple: today's format on every layer.
    pub const fn named() -> Self {
        Self {
            ack: BodyCodec::Named,
            inner: BodyCodec::Named,
            outer: BodyCodec::Named,
        }
    }

    /// The legacy triple for a request with the given ack codec (the rollout
    /// hold: numeric requests still get named bridge emission; the ack body
    /// itself follows the request codec elsewhere).
    pub const fn from_request(ack: BodyCodec) -> Self {
        Self {
            ack,
            inner: BodyCodec::Named,
            outer: BodyCodec::Named,
        }
    }

    /// Test/inspection seam: legacy named ack and outer with the inner codec
    /// explicit, so bridge tests state inner vs outer separately.
    pub const fn with_inner(inner: BodyCodec) -> Self {
        Self {
            ack: BodyCodec::Named,
            inner,
            outer: BodyCodec::Named,
        }
    }

    /// Numeric tagged `SubscriptionData` inner payloads.
    pub const fn numeric_inner(&self) -> bool {
        matches!(self.inner, BodyCodec::Numeric)
    }

    /// Numeric `SubscriptionPush` outer frames.
    pub const fn numeric_outer(&self) -> bool {
        matches!(self.outer, BodyCodec::Numeric)
    }
}
