use std::future::Future;
use std::pin::Pin;

use shamir_connect::server::conn_services::ConnectionServices;
use shamir_connect::server::session::Session;

use crate::security::http_rest::NativeDbHandler;

use super::handler::{DbRequest, ShamirDbHandler};

/// STRICT-DECODERS (#2203 part b): the native peer-request decode must
/// consume exactly the whole input and must not traverse a nesting bomb.
/// The caller (`handler/core.rs`) runs the DEPTH-ONLY iterative gate
/// ([`decode_request_gated`]) FIRST — so neither recursive stage
/// (alias preflight, typed decode) is ever started on a nesting bomb —
/// and this function keeps the strict full-extent scan (linear,
/// non-recursive) before the ORIGINAL borrowed `rmp_serde::from_slice`.
/// Trailing bytes are refused too. The error type is unchanged
/// (`rmp_serde::decode::Error`), so the caller's existing typed
/// `invalid_request` refusal is preserved; valid single-value requests
/// behave exactly as before.
pub(in crate::engine::db_handler) fn decode_db_request_strict(
    req: &[u8],
) -> Result<DbRequest, rmp_serde::decode::Error> {
    request_extent_precheck(req)?;
    rmp_serde::from_slice(req)
}

/// PRIVATE later validation: the strict full-extent scan runs AFTER the
/// depth-only gate and the alias preflight, refusing trailing bytes and
/// malformed, truncated, oversized or over-deep input with the prior
/// specific typed errors. Same typed error as [`decode_db_request_strict`];
/// no visibility is widened.
pub(in crate::engine::db_handler) fn request_extent_precheck(
    req: &[u8],
) -> Result<(), rmp_serde::decode::Error> {
    let scanned = shamir_connect::common::msgpack_extent::scan_depth(req);
    match scanned {
        Some(len) if len == req.len() => Ok(()),
        Some(_) => Err(rmp_serde::decode::Error::Syntax(
            "trailing bytes after the request value".to_owned(),
        )),
        None => Err(rmp_serde::decode::Error::Syntax(
            "malformed, truncated, oversized or over-deep request value".to_owned(),
        )),
    }
}

/// STRICT gate ORDER (#2203 part b): the DEPTH-ONLY iterative gate runs
/// FIRST — refusing ONLY confirmed container nesting past the protocol
/// limit, with a distinctive `depth limit` message — so the recursion in
/// `validate_request_alias_caps` and the typed decode never starts on a
/// nesting bomb, while malformed/truncated/oversize/trailing input is
/// NOT gate-refused and keeps reaching the alias preflight and the
/// strict full-extent scan/decode with their prior specific errors.
/// Alias caps still precede typed `DbRequest` materialization so the
/// capped-allocation behavior is preserved.
pub(in crate::engine::db_handler) fn decode_request_gated(
    req: &[u8],
) -> Result<DbRequest, rmp_serde::decode::Error> {
    if shamir_connect::common::msgpack_extent::depth_exceeds(
        req,
        shamir_connect::common::msgpack_extent::DEFAULT_MAX_INPUT,
        shamir_connect::common::msgpack_extent::DEFAULT_MAX_DEPTH,
    ) {
        return Err(rmp_serde::decode::Error::Syntax(format!(
            "request container nesting exceeds the protocol depth limit ({})",
            shamir_connect::common::msgpack_extent::DEFAULT_MAX_DEPTH
        )));
    }
    shamir_query_types::validate_request_alias_caps(req)?;
    decode_db_request_strict(req)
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
