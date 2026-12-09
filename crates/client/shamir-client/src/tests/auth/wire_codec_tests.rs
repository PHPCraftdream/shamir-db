//! Wire-dict-3 client-codec oracles (brief 234): the request encode entry
//! and the sniffing reply decode entry, Named and Numeric.
//!
//! All literals are derived, never invented: `00` for the numeric `Ping`
//! root is the bare declaration id 0 (roots oracle
//! `shamir-query-types/src/wire/codec/tests/derive/converted/roots_side/`),
//! the numeric `tx_rolled_back` bytes come from `wire_encode` of the typed
//! value (declaration index 18, asserted explicitly below), and the reject
//! hex vectors are copied from the shared vector file
//! `shamir-query-types/src/wire/tests/wire_dictionary/vectors/numeric_vectors.json`
//! (family `reject`; the file has no `root`/`dbresponse-tx-rolled-back`
//! entry on this branch — reported in the round notes).

use shamir_query_types::wire::codec::wire_encode;
use shamir_query_types::wire::preflight::BodyCodec;
use shamir_query_types::wire::{DbRequest, DbResponse};

use crate::client::{decode_db_response, encode_request_into};
use crate::error::decode_db_response_strict;

/// A request with a payload: the fielded `DbRequest::GetDdlOpStatus`
/// variant (declaration index 20, plain-string fields only).
fn payload_request() -> DbRequest {
    DbRequest::GetDdlOpStatus {
        db: "db".to_string(),
        repo: "repo".to_string(),
        table: "table".to_string(),
        op_id: "op".to_string(),
    }
}

/// (a) Named: byte-identical to `rmp_serde::to_vec_named` of the same typed
/// value, for the unit `Ping` and one payload request.
#[test]
fn named_request_bytes_equal_to_vec_named() {
    for req in [DbRequest::Ping, payload_request()] {
        let mut buf = Vec::new();
        encode_request_into(&mut buf, &req, BodyCodec::Named).expect("named encode");
        assert_eq!(
            buf,
            rmp_serde::to_vec_named(&req).expect("reference encode")
        );
    }
}

/// (b) Numeric: equals `wire_encode` of the same typed value; `Ping` is the
/// single byte `00` (bare declaration id 0). For the payload request the
/// root is asserted directly — not only helper-vs-helper — as the one-entry
/// map `{20: payload}`: fixmap header `81` followed by the declaration
/// index 20 of `GetDdlOpStatus` (roots oracle `request_tests.rs`, lines
/// 304-311, which pins `GetDdlOpStatus` to index 20).
#[test]
fn numeric_request_bytes_equal_wire_encode() {
    let mut buf = Vec::new();
    encode_request_into(&mut buf, &DbRequest::Ping, BodyCodec::Numeric).expect("numeric encode");
    assert_eq!(buf, vec![0x00]);
    assert_eq!(
        buf,
        wire_encode(&DbRequest::Ping).expect("reference encode")
    );

    let req = payload_request();
    let mut buf = Vec::new();
    encode_request_into(&mut buf, &req, BodyCodec::Numeric).expect("numeric encode");
    assert_eq!(buf, wire_encode(&req).expect("reference encode"));
    // The actual root, independent of both helpers: the numeric external-enum
    // map `{20: payload}` (index 20 from the request_tests.rs oracle above).
    assert_eq!(buf[0], 0x81, "one-entry numeric root map");
    assert_eq!(buf[1], 20, "GetDdlOpStatus declaration index");
}

/// The reply entry accepts the named `Pong` bytes and reports `Named`.
#[test]
fn reply_entry_accepts_named_pong() {
    let bytes = rmp_serde::to_vec_named(&DbResponse::Pong).expect("named pong");
    let (response, codec) = decode_db_response(&bytes).expect("named pong decodes");
    assert!(matches!(response, DbResponse::Pong));
    assert_eq!(codec, BodyCodec::Named);
}

/// The reply entry accepts the numeric `Pong` bytes (`00`, bare id 0) and
/// reports `Numeric` — a numeric reply is accepted whatever the request
/// codec is.
#[test]
fn reply_entry_accepts_numeric_pong() {
    let (response, codec) = decode_db_response(&[0x00]).expect("numeric pong decodes");
    assert!(matches!(response, DbResponse::Pong));
    assert_eq!(codec, BodyCodec::Numeric);
}

/// The reply entry accepts the numeric `tx_rolled_back` response and
/// reports `Numeric`. The bytes are `wire_encode` of the typed value; the
/// root is the one-entry map `{18: payload}` (fixmap header `81` followed
/// by the declaration index 18 of `TxRolledBack`).
#[test]
fn reply_entry_accepts_numeric_tx_rolled_back() {
    let value = DbResponse::TxRolledBack { tx_handle: 9 };
    let bytes = wire_encode(&value).expect("numeric tx_rolled_back");
    assert_eq!(bytes[0], 0x81, "one-entry numeric root map");
    assert_eq!(bytes[1], 18, "TxRolledBack declaration index");
    let (response, codec) = decode_db_response(&bytes).expect("numeric reply decodes");
    assert!(matches!(
        response,
        DbResponse::TxRolledBack { tx_handle: 9 }
    ));
    assert_eq!(codec, BodyCodec::Numeric);
}

/// Shared root reject vectors that apply to a reply: trailing bytes,
/// unknown identifier, second map entry, and the empty body. Every one is
/// an error — never a panic and never a decode under the other codec.
///
/// The numeric trailing-bytes vector is additionally checked against the
/// *selected* strict numeric decoder's own diagnostic: `wire_decode` of the
/// body yields `StrictIdsError::Decode(Syntax("trailing bytes after
/// MessagePack value"))` (`codec/entry.rs`), whose `Display` is
/// "MessagePack decoding failed: <message>" (`strict_ids.rs`); the client
/// maps that verbatim into `ClientError::Decode` (`api/codec.rs`
/// `map_strict_ids_error`). Asserting the exact string proves the failure
/// came from the numeric path — a Named fallback would produce a different
/// `rmp_serde` message.
#[test]
fn reply_entry_rejects_shared_root_reject_vectors() {
    // numeric_vectors.json family `reject`:
    let rejects: [(&str, Vec<u8>); 4] = [
        ("reject-trailing-bytes", vec![0x00, 0xff]),
        ("reject-unknown-identifier", vec![0x81, 0x63, 0xc0]),
        ("reject-second-entry", vec![0x82, 0x00, 0xc0, 0x01, 0xc0]),
        ("empty body", Vec::new()),
    ];
    for (name, bytes) in rejects {
        let result = decode_db_response(&bytes);
        assert!(result.is_err(), "{name}: expected an error");
    }

    // Trailing bytes: the numeric decoder's diagnostic, exactly. The body
    // sniffs as Numeric (bare id 0), so `wire_decode` runs, decodes the
    // valid `00` prefix, then fails the whole-buffer strictness check; the
    // strict-ids Display text must survive `map_strict_ids_error` verbatim.
    let err = match decode_db_response(&[0x00, 0xff]) {
        Err(crate::error::ClientError::Decode(e)) => e,
        other => panic!("expected ClientError::Decode, got {other:?}"),
    };
    let expected =
        "MessagePack decoding failed: trailing bytes after MessagePack value".to_string();
    assert_eq!(
        err.to_string(),
        expected,
        "trailing bytes must surface the strict numeric decoder's diagnostic, not a Named fallback"
    );
}

/// The sniff-failure path is the named strict decoder's verdict, verbatim:
/// for the empty body, `decode_db_response` fails with the very same
/// `ClientError::Decode` message as `decode_db_response_strict`, the decoder
/// every application peer uses since the strict-decoding landing (no
/// synthetic "body codec sniff failed" wrapper, no retry under the other
/// codec). The unclassifiable case is preserved as Named: whatever the
/// strict named decoder accepts, the entry still accepts.
#[test]
fn sniff_failure_preserves_strict_named_error() {
    let strict = decode_db_response_strict(&[]);
    let err = match decode_db_response(&[]) {
        Err(crate::error::ClientError::Decode(e)) => e,
        other => panic!("expected ClientError::Decode, got {other:?}"),
    };
    let strict_err = match strict {
        Err(crate::error::ClientError::Decode(e)) => e,
        other => panic!("strict decoder must refuse the empty body, got {other:?}"),
    };
    assert_eq!(
        err.to_string(),
        strict_err.to_string(),
        "sniff-failure error must match the strict named decoder's error exactly"
    );
}
