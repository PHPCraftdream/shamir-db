use std::future::Future;
use std::pin::Pin;

use shamir_connect::server::conn_services::ConnectionServices;
use shamir_connect::server::session::Session;

use crate::security::http_rest::NativeDbHandler;

use super::handler::{DbRequest, ShamirDbHandler};

/// STRICT-DECODERS (#2203 part b): the native peer-request decode must
/// consume exactly the whole input. The bounded, non-allocating,
/// iterative extent scanner (`shamir_connect::common::
/// msgpack_extent::scan`) pre-checks the shape — malformed, truncated,
/// reserved-marker, oversized or over-deep input is refused — then the
/// ORIGINAL borrowed `rmp_serde::from_slice` decodes. Trailing bytes are
/// refused too. The error type is unchanged (`rmp_serde::decode::Error`), so
/// the caller's existing typed `invalid_request` refusal is preserved;
/// valid single-value requests behave exactly as before.
pub(in crate::engine::db_handler) fn decode_db_request_strict(
    req: &[u8],
) -> Result<DbRequest, rmp_serde::decode::Error> {
    let scanned = shamir_connect::common::msgpack_extent::scan(req);
    match scanned {
        Some(len) if len == req.len() => {}
        Some(_) => {
            return Err(rmp_serde::decode::Error::Syntax(
                "trailing bytes after the request value".to_owned(),
            ));
        }
        None => {
            return Err(rmp_serde::decode::Error::Syntax(
                "malformed, truncated, oversized or over-deep request value".to_owned(),
            ));
        }
    }
    rmp_serde::from_slice(req)
}

impl NativeDbHandler for ShamirDbHandler {
    fn handle_decoded<'a>(
        &'a self,
        session: &'a Session,
        request: DbRequest,
        conn: &'a ConnectionServices,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<u8>, String>> + Send + 'a>> {
        Box::pin(ShamirDbHandler::handle_decoded(
            self, session, request, conn,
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
    ) -> Pin<Box<dyn Future<Output = Result<Vec<u8>, String>> + Send + 'a>> {
        Box::pin(ShamirDbHandler::handle_decoded_with_request_id(
            self, session, request, conn, client_rid,
        ))
    }

    fn cleanup_session(&self, sid: &[u8; 32]) {
        drop(self.tx_registry().remove_for_session(sid));
        drop(self.cursor_registry().remove_all_for_session(sid));
    }
}
