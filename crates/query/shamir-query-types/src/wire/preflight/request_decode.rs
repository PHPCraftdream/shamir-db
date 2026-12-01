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
use crate::wire::preflight::numeric_caps::{validate_numeric_request_caps, NumericPreflightError};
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
    /// The named path failed its alias-cap preflight validation.
    NamedPreflight(RmpDecodeError),
    /// The named path failed to decode the body as a [`DbRequest`].
    NamedDecode(RmpDecodeError),
    /// The numeric path failed its raw-depth walk.
    NumericDepth(RawCursorError),
    /// The numeric path failed its cap validation.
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
/// codec; there is no retry under the other codec.
pub fn decode_db_request(body: &[u8]) -> Result<DecodedRequest, RequestDecodeError> {
    let codec = sniff_root(body).map_err(RequestDecodeError::Sniff)?;
    let request = match codec {
        BodyCodec::Named => {
            validate_request_alias_caps(body).map_err(RequestDecodeError::NamedPreflight)?;
            rmp_serde::from_slice::<DbRequest>(body).map_err(RequestDecodeError::NamedDecode)?
        }
        BodyCodec::Numeric => {
            walk_raw_body(body).map_err(RequestDecodeError::NumericDepth)?;
            validate_numeric_request_caps(body).map_err(RequestDecodeError::NumericCaps)?;
            wire_decode::<DbRequest>(body).map_err(RequestDecodeError::NumericDecode)?
        }
    };
    Ok(DecodedRequest { request, codec })
}
