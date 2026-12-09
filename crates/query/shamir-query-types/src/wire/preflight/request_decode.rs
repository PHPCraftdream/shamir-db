//! Decode a raw request body into a [`DbRequest`], after the pre-decode
//! classification performed by [`sniff_root`].
//!
//! The codec decision comes from the caller (or the root sniff) and is never
//! retried under another codec: a body classified [`BodyCodec::Named`] goes
//! through the named path only, a body classified [`BodyCodec::Numeric`]
//! through the numeric path only.

use rmp_serde::decode::Error as RmpDecodeError;

use crate::batch::options::validate_request_alias_caps;
use crate::wire::codec::{wire_decode, StrictIdsError};
use crate::wire::db_message::DbRequest;
use crate::wire::preflight::numeric_caps::{
    validate_numeric_request_alias_caps, NumericPreflightError,
};
use crate::wire::preflight::raw_cursor::{walk_raw_body, RawCursorError};
use crate::wire::preflight::root_sniff::{sniff_root, BodyCodec, RootSniffError};

/// A successfully decoded request, together with the codec that decoded it.
#[derive(Debug)]
pub struct DecodedRequest {
    pub request: DbRequest,
    pub codec: BodyCodec,
}

/// Why a request body could not be decoded.
#[derive(Debug)]
pub enum RequestDecodeError {
    /// The root sniff could not classify the body.
    Sniff(RootSniffError),
    /// Named path raw-depth walker refused the body.
    NamedDepth(RawCursorError),
    /// The named path failed its alias-cap preflight validation.
    NamedPreflight(RmpDecodeError),
    /// The named path failed to decode the body as a [`DbRequest`].
    NamedDecode(RmpDecodeError),
    /// Numeric path failed the bounded raw-depth walk.
    NumericDepth(RawCursorError),
    /// Numeric path failed its schema-aware alias cap preflight.
    NumericCaps(NumericPreflightError),
    /// The numeric path failed its strict decode of the body as a [`DbRequest`].
    NumericDecode(StrictIdsError<RmpDecodeError>),
}

impl RequestDecodeError {
    /// Codec a failure reply is encoded in: the codec of the path that failed;
    /// a body the sniff could not classify answers named.
    pub fn reply_codec(&self) -> BodyCodec {
        match self {
            RequestDecodeError::Sniff(_)
            | RequestDecodeError::NamedDepth(_)
            | RequestDecodeError::NamedPreflight(_)
            | RequestDecodeError::NamedDecode(_) => BodyCodec::Named,
            RequestDecodeError::NumericDepth(_)
            | RequestDecodeError::NumericCaps(_)
            | RequestDecodeError::NumericDecode(_) => BodyCodec::Numeric,
        }
    }
}

impl core::fmt::Display for RequestDecodeError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            // The named decode path surfaces the raw rmp_serde error text
            // verbatim, matching the pre-existing native call site.
            RequestDecodeError::NamedDepth(e) => write!(f, "named body depth walk failed: {e}"),
            RequestDecodeError::NamedPreflight(e) | RequestDecodeError::NamedDecode(e) => {
                write!(f, "{e}")
            }
            RequestDecodeError::Sniff(e) => write!(f, "request body could not be classified: {e}"),
            RequestDecodeError::NumericDepth(e) => write!(f, "numeric body depth walk failed: {e}"),
            RequestDecodeError::NumericCaps(e) => {
                write!(f, "numeric body failed cap validation: {e}")
            }
            RequestDecodeError::NumericDecode(e) => {
                write!(f, "numeric body failed strict decode: {e}")
            }
        }
    }
}

impl std::error::Error for RequestDecodeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            RequestDecodeError::Sniff(e) => Some(e),
            RequestDecodeError::NamedDepth(e) => Some(e),
            RequestDecodeError::NamedPreflight(e) | RequestDecodeError::NamedDecode(e) => Some(e),
            RequestDecodeError::NumericDepth(e) => Some(e),
            RequestDecodeError::NumericCaps(e) => Some(e),
            RequestDecodeError::NumericDecode(e) => Some(e),
        }
    }
}

/// Decode a raw request body into a [`DbRequest`].
///
/// The body is classified once by [`sniff_root`] and decoded under exactly one
/// codec; there is no retry under the other codec. Each codec path runs the
/// bounded iterative raw-depth walk exactly once over the whole body before
/// any recursive decoding; the numeric alias-cap walk is a separate,
/// schema-aware pass over the same cursor primitives.
pub fn decode_db_request(body: &[u8]) -> Result<DecodedRequest, RequestDecodeError> {
    let codec = sniff_root(body).map_err(RequestDecodeError::Sniff)?;
    let request = match codec {
        BodyCodec::Named => {
            // The over-depth refusal comes first so the recursive serde alias
            // visitor never sees a body past the physical bound; other raw
            // errors are reported only after the alias walker's established
            // diagnostics, preserving its error precedence.
            let raw_walk = walk_raw_body(body);
            if raw_walk == Err(RawCursorError::DepthExceeded) {
                return Err(RequestDecodeError::NamedDepth(
                    RawCursorError::DepthExceeded,
                ));
            }
            validate_request_alias_caps(body).map_err(RequestDecodeError::NamedPreflight)?;
            raw_walk.map_err(RequestDecodeError::NamedDepth)?;
            rmp_serde::from_slice::<DbRequest>(body).map_err(RequestDecodeError::NamedDecode)?
        }
        BodyCodec::Numeric => {
            // The shared iterative raw walk runs FIRST — before any recursive
            // schema traversal — so the physical depth bound guards the alias
            // walker itself. Alias caps then keep their established
            // classification (a fully parseable over-cap body still reports
            // NumericCaps after the walk succeeds).
            walk_raw_body(body).map_err(RequestDecodeError::NumericDepth)?;
            validate_numeric_request_alias_caps(body).map_err(RequestDecodeError::NumericCaps)?;
            wire_decode::<DbRequest>(body).map_err(RequestDecodeError::NumericDecode)?
        }
    };
    Ok(DecodedRequest { request, codec })
}
