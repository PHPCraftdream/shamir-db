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

    /// The typed triple of the opted-in dual-server cohort (report 451
    /// §3.4): numeric DB ack request, numeric `SubscriptionData` inner
    /// bin and numeric `SubscriptionPush` outer frames. Built ONLY by
    /// the lane-4 cohort selector for the proven mode — a Named request
    /// never reaches this constructor.
    pub const fn numeric(ack: BodyCodec) -> Self {
        Self {
            ack,
            inner: BodyCodec::Numeric,
            outer: BodyCodec::Numeric,
        }
    }

    /// Test seam: legacy named ack and outer with the inner codec explicit,
    /// so bridge tests state inner vs outer separately. Production builds the
    /// numeric profile only through the (lane-4) cohort selector.
    #[cfg(test)]
    pub const fn with_inner(inner: BodyCodec) -> Self {
        Self {
            ack: BodyCodec::Named,
            inner,
            outer: BodyCodec::Named,
        }
    }
}
