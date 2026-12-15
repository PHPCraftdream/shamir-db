use std::future::Future;
use std::pin::Pin;

use shamir_connect::server::conn_services::ConnectionServices;
use shamir_connect::server::session::Session;
use shamir_query_types::wire::preflight::raw_cursor::MAX_RAW_WIRE_DEPTH;
use shamir_query_types::wire::preflight::{
    decode_db_request, sniff_root, BodyCodec, DecodedRequest,
};

use crate::security::http_rest::NativeDbHandler;

use super::handler::{DbRequest, ShamirDbHandler};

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

impl NativeDbHandler for ShamirDbHandler {
    fn handle_decoded<'a>(
        &'a self,
        session: &'a Session,
        request: DbRequest,
        conn: &'a ConnectionServices,
        _codec: BodyCodec,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<u8>, String>> + Send + 'a>> {
        Box::pin(ShamirDbHandler::handle_decoded(
            self,
            session,
            request,
            conn,
            BodyCodec::Numeric,
        ))
    }

    /// R4b-1 — rid-carrying override of the trait default: the client's
    /// OPTIONAL transport `rid` is forwarded into the handler's
    /// `pub(crate)` rid-carrying path so it reaches the in-flight activity
    /// registration alongside the minted execution id.
    fn handle_decoded_with_request_id<'a>(
        &'a self,
        session: &'a Session,
        request: DbRequest,
        conn: &'a ConnectionServices,
        client_rid: Option<u32>,
        _codec: BodyCodec,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<u8>, String>> + Send + 'a>> {
        Box::pin(
            crate::db_handler::subscribe_handler::with_projected_reply_slot(move || {
                ShamirDbHandler::handle_decoded_with_request_id(
                    self,
                    session,
                    request,
                    conn,
                    client_rid,
                    BodyCodec::Numeric,
                )
            }),
        )
    }

    fn cleanup_session(&self, sid: &[u8; 32]) {
        drop(self.tx_registry().remove_for_session(sid));
        drop(self.cursor_registry().remove_all_for_session(sid));
    }
}
