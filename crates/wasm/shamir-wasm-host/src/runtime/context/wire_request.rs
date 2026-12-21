use shamir_query_builder::shamir_query_types::batch::BatchRequest;
use shamir_query_builder::shamir_query_types::wire::codec::wire_decode;

use super::wire_named::{decode_named_request, NamedRequest};

/// The two `db_execute` guest wire forms.
pub(crate) enum WireRequest {
    Numeric,
    Named(NamedRequest),
}

/// Detect the `db_execute` request form by disjoint key domains.
pub(crate) fn decode_wire_request(bytes: &[u8]) -> Result<WireRequest, String> {
    match wire_decode::<BatchRequest>(bytes) {
        Ok(_) => Ok(WireRequest::Numeric),
        Err(numeric_error) => match decode_named_request(bytes) {
            Ok(named) => Ok(WireRequest::Named(named)),
            Err(named_error) => Err(format!(
                "execute: request decode error: {numeric_error}; named form: {named_error}"
            )),
        },
    }
}
