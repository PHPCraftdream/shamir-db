use shamir_query_types::wire::preflight::raw_cursor::MAX_RAW_WIRE_DEPTH;
use shamir_query_types::wire::preflight::{
    decode_db_request, sniff_root, BodyCodec, DecodedRequest,
};

/// Database request bodies are gated at `MAX_RAW_WIRE_DEPTH` before numeric
/// validation or decoding.
pub(in crate::engine::db_handler) fn decode_request_gated(
    req: &[u8],
) -> Result<DecodedRequest, (String, BodyCodec)> {
    let codec = BodyCodec::Numeric;
    if shamir_connect::common::msgpack_extent::depth_exceeds(
        req,
        shamir_connect::common::msgpack_extent::DEFAULT_MAX_INPUT,
        MAX_RAW_WIRE_DEPTH,
    ) {
        return Err((
            format!(
                "request container nesting exceeds the protocol depth limit ({})",
                MAX_RAW_WIRE_DEPTH
            ),
            codec,
        ));
    }
    if !matches!(sniff_root(req), Ok(BodyCodec::Numeric)) {
        return Err(("numeric request required".to_owned(), codec));
    }
    decode_db_request(req)
        .map(|decoded| DecodedRequest {
            request: decoded.request,
            codec,
        })
        .map_err(|e| (e.to_string(), codec))
}
