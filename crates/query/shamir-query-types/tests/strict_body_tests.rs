//! Request-body raw-depth, exact-consumption and cap-layer boundary tests
//! for both wire codecs (task #365).
//!
//! Every refusal control asserts the exact typed error variant — the
//! control proves a typed refusal, never a panic or a fallback decode.
//! Depth offsets: the named form is internally tagged, so the body root
//! map is level 1 and `BatchRequest` is level 2 (id lists start at 3);
//! the numeric form wraps the payload in an external-enum map, so id
//! lists start at level 4. Both forms must accept the exact
//! `MAX_RAW_WIRE_DEPTH` boundary and reject one level deeper.

use shamir_collections::TMap;
use shamir_query_types::batch::{BatchRequest, QueryEntry};
use shamir_query_types::wire::codec::{wire_encode, StrictIdsError};
use shamir_query_types::wire::preflight::numeric_caps::{AliasCollection, NumericPreflightError};
use shamir_query_types::wire::preflight::raw_cursor::{RawCursorError, MAX_RAW_WIRE_DEPTH};
use shamir_query_types::wire::preflight::{decode_db_request, BodyCodec, RequestDecodeError};
use shamir_query_types::wire::DbRequest;
use shamir_types::types::value::QueryValue;

fn request_with_nested_id(depth: usize) -> DbRequest {
    let id = (0..depth).fold(QueryValue::Null, |value, _| QueryValue::List(vec![value]));
    let mut queries: TMap<String, QueryEntry> = TMap::default();
    queries.insert(
        "q".to_string(),
        QueryEntry::from(shamir_query_types::read::ReadQuery::new("items")),
    );
    let batch = BatchRequest {
        id,
        name: None,
        transactional: false,
        isolation: None,
        durability: None,
        index_visibility: None,
        visibility_wait: None,
        queries,
        return_all: true,
        return_only: None,
        limits: Default::default(),
        interner_epochs: TMap::default(),
        result_encoding: Default::default(),
    };
    DbRequest::Execute {
        query_version: 4,
        db: "main".to_string(),
        batch,
    }
}

#[test]
fn both_request_codecs_reject_trailing_bytes_with_typed_refusal() {
    let mut named_trailing = rmp_serde::to_vec_named(&DbRequest::Ping).expect("named Ping");
    named_trailing.push(0xff);
    assert!(matches!(
        decode_db_request(&named_trailing),
        Err(RequestDecodeError::NamedDepth(RawCursorError::Malformed))
    ));

    let mut numeric_trailing = wire_encode(&DbRequest::Ping).expect("numeric Ping");
    numeric_trailing.push(0xff);
    assert!(matches!(
        decode_db_request(&numeric_trailing),
        Err(RequestDecodeError::NumericDepth(RawCursorError::Malformed))
    ));
}

#[test]
fn named_request_accepts_exact_depth_and_rejects_one_deeper() {
    let at_limit = rmp_serde::to_vec_named(&request_with_nested_id(MAX_RAW_WIRE_DEPTH - 2))
        .expect("named at-limit body");
    let decoded = decode_db_request(&at_limit).expect("named boundary request passes");
    assert_eq!(decoded.codec, BodyCodec::Named);

    let over_limit = rmp_serde::to_vec_named(&request_with_nested_id(MAX_RAW_WIRE_DEPTH - 1))
        .expect("named over-limit body");
    assert!(matches!(
        decode_db_request(&over_limit),
        Err(RequestDecodeError::NamedDepth(
            RawCursorError::DepthExceeded
        ))
    ));
}

#[test]
fn numeric_request_accepts_exact_depth_and_rejects_one_deeper() {
    let at_limit = wire_encode(&request_with_nested_id(MAX_RAW_WIRE_DEPTH - 3))
        .expect("numeric at-limit body");
    let decoded = decode_db_request(&at_limit).expect("numeric boundary request passes");
    assert_eq!(decoded.codec, BodyCodec::Numeric);

    let over_limit = wire_encode(&request_with_nested_id(MAX_RAW_WIRE_DEPTH - 2))
        .expect("numeric over-limit body");
    assert!(matches!(
        decode_db_request(&over_limit),
        Err(RequestDecodeError::NumericDepth(
            RawCursorError::DepthExceeded
        ))
    ));
}

#[test]
fn numeric_alias_cap_error_layer_stays_typed_and_precedes_depth() {
    let mut over_cap = vec![
        0x81, 0x02, 0x82, 0x01, 0xa1, b'x', 0x02, 0x82, 0x00, 0xc0, 0x07, 0xde, 0x03, 0xe9,
    ];
    for _ in 0..1001 {
        over_cap.extend_from_slice(&[0xa0, 0x80]);
    }
    assert!(matches!(
        decode_db_request(&over_cap),
        Err(RequestDecodeError::NumericCaps(
            NumericPreflightError::AliasCapExceeded(AliasCollection::Queries)
        ))
    ));
}

#[test]
fn named_alias_cap_diagnostic_matches_standalone_helper_exactly() {
    let mut truncated_key = vec![
        0x81, 0xa5, b'b', b'a', b't', b'c', b'h', 0x81, 0xa7, b'q', b'u', b'e', b'r', b'i', b'e',
        b's', 0xde, 0x03, 0xe9,
    ];
    for _ in 0..1000 {
        truncated_key.extend_from_slice(&[0xa0, 0x80]);
    }
    truncated_key.push(0xa0);
    let standalone = shamir_query_types::validate_request_alias_caps(&truncated_key)
        .unwrap_err()
        .to_string();
    match decode_db_request(&truncated_key) {
        Err(RequestDecodeError::NamedPreflight(error)) => {
            assert_eq!(error.to_string(), standalone);
        }
        other => panic!("expected NamedPreflight cap refusal, got {other:?}"),
    }
}

#[test]
fn numeric_strict_identifier_failures_keep_their_typed_layer() {
    assert!(matches!(
        decode_db_request(&[0x81, 0x63, 0xc0]),
        Err(RequestDecodeError::NumericDecode(
            StrictIdsError::InvalidIdentifier
        ))
    ));
}
