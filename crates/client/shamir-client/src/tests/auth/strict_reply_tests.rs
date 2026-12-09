//! Strict shared request/reply body boundary tests.

use shamir_query_types::wire::codec::wire_encode;
use shamir_query_types::wire::preflight::raw_cursor::MAX_RAW_WIRE_DEPTH;
use shamir_query_types::wire::preflight::{decode_db_request, BodyCodec};
use shamir_query_types::wire::{DbRequest, DbResponse};

use crate::builder::batch::Batch;
use crate::builder::Query;
use crate::client::decode_db_response;
use crate::{ClientError, CURRENT_QUERY_LANG_VERSION};

fn deep_record(depth: usize) -> DbResponse {
    let value = (0..depth).fold(shamir_types::types::value::QueryValue::Null, |value, _| {
        shamir_types::types::value::QueryValue::List(vec![value])
    });
    DbResponse::Record {
        record: shamir_query_types::read::QueryRecord::Direct(value),
    }
}

fn expect_typed_decode_refusal(result: Result<(DbResponse, BodyCodec), ClientError>) {
    match result {
        Err(ClientError::Decode(_)) => {}
        other => panic!("expected typed ClientError::Decode refusal, got {other:?}"),
    }
}

#[test]
fn reply_consumption_depth_and_kind_refusals_are_typed() {
    let mut named_trailing = rmp_serde::to_vec_named(&DbResponse::Pong).expect("named Pong");
    named_trailing.push(0xff);
    expect_typed_decode_refusal(decode_db_response(&named_trailing));

    let mut numeric_trailing = wire_encode(&DbResponse::Pong).expect("numeric Pong");
    numeric_trailing.push(0xff);
    expect_typed_decode_refusal(decode_db_response(&numeric_trailing));

    let limit = MAX_RAW_WIRE_DEPTH;
    let mut named_value = shamir_types::types::value::QueryValue::Null;
    for _ in 0..limit - 1 {
        named_value = shamir_types::types::value::QueryValue::List(vec![named_value]);
    }
    let named_ok = rmp_serde::to_vec_named(&DbResponse::Record {
        record: shamir_query_types::read::QueryRecord::Direct(named_value),
    })
    .expect("named depth-limit reply");
    let (named, codec) = decode_db_response(&named_ok).expect("named depth limit");
    assert!(matches!(named, DbResponse::Record { .. }));
    assert_eq!(codec, BodyCodec::Named);
    let mut named_over_value = shamir_types::types::value::QueryValue::Null;
    for _ in 0..limit {
        named_over_value = shamir_types::types::value::QueryValue::List(vec![named_over_value]);
    }
    let named_over = rmp_serde::to_vec_named(&DbResponse::Record {
        record: shamir_query_types::read::QueryRecord::Direct(named_over_value),
    })
    .expect("named over-limit reply");
    expect_typed_decode_refusal(decode_db_response(&named_over));

    // Numeric `DbResponse::Record` wraps the value in TWO maps (outer enum
    // map, then struct-variant payload map), so the accepted boundary sits
    // one list lower than the named form: enum map + payload map + lists.
    let numeric_ok = wire_encode(&deep_record(limit - 2)).expect("numeric depth-limit reply");
    let (numeric, codec) = decode_db_response(&numeric_ok).expect("numeric depth limit");
    assert!(matches!(numeric, DbResponse::Record { .. }));
    assert_eq!(codec, BodyCodec::Numeric);
    let numeric_over = wire_encode(&deep_record(limit - 1)).expect("numeric over-limit reply");
    expect_typed_decode_refusal(decode_db_response(&numeric_over));

    // The historical named arm refuses numeric variant indices for `kind`.
    let numeric_kind = [0x81, 0xa4, b'k', b'i', b'n', b'd', 0x00];
    let error = match decode_db_response(&numeric_kind) {
        Err(ClientError::Decode(error)) => error,
        other => panic!("expected typed kind refusal, got {other:?}"),
    };
    assert!(error.to_string().contains("kind` tag must be a string"));
}

#[test]
fn realistic_builder_request_bodies_pass_shared_preflight() {
    let mut batch = Batch::new();
    batch.query("items", Query::from("items"));
    let request = DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: "main".to_string(),
        batch: batch.build(),
    };

    let named = rmp_serde::to_vec_named(&request).expect("named request body");
    let decoded = decode_db_request(&named).expect("builder named request passes");
    assert_eq!(decoded.codec, BodyCodec::Named);

    let numeric = wire_encode(&request).expect("numeric request body");
    let decoded = decode_db_request(&numeric).expect("builder numeric request passes");
    assert_eq!(decoded.codec, BodyCodec::Numeric);
}
