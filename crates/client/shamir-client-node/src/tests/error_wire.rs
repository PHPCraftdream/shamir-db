#[path = "../token/views.rs"]
mod views;

use std::collections::BTreeMap;

use serde::de::IgnoredAny;
use shamir_client as core;
use shamir_query_types::batch::BatchOp;
use shamir_query_types::read::QueryResult;
use shamir_query_types::subscription_wire::{SubscribeGrant, UnsubscribeGrant};
use shamir_query_types::wire::DbResponse;
use shamir_query_types::TableRef;
use zeroize::Zeroizing;

// TMap reaches the test through the query-builder re-export: the response
// `results` map is a real `TMap<String, QueryResult>`, never hand-assembled
// bytes.
use core::builder::shamir_collections::TMap;

const LEGACY_NAMED_BATCH_REQUEST: &[u8] = &[
    0x82, 0xa2, b'i', b'd', 0xa1, b'q', 0xa7, b'q', b'u', b'e', b'r', b'i', b'e', b's', 0x81, 0xa4,
    b'r', b'o', b'w', b's', 0x81, 0xa4, b'f', b'r', b'o', b'm', 0xa5, b'i', b't', b'e', b'm', b's',
];

const NORMALIZED_NAMED_BATCH_REQUEST: &[u8] = &[
    0x86, 0xa2, b'i', b'd', 0xa1, b'q', 0xad, b't', b'r', b'a', b'n', b's', b'a', b'c', b't', b'i',
    b'o', b'n', b'a', b'l', 0xc2, 0xa7, b'q', b'u', b'e', b'r', b'i', b'e', b's', 0x81, 0xa4, b'r',
    b'o', b'w', b's', 0x83, 0xa4, b'f', b'r', b'o', b'm', 0xa5, b'i', b't', b'e', b'm', b's', 0xa6,
    b's', b'e', b'l', b'e', b'c', b't', 0x82, 0xa5, b'i', b't', b'e', b'm', b's', 0x91, 0x81, 0xa4,
    b't', b'y', b'p', b'e', 0xa3, b'a', b'l', b'l', 0xa8, b'd', b'i', b's', b't', b'i', b'n', b'c',
    b't', 0xc2, 0xad, b'r', b'e', b't', b'u', b'r', b'n', b'_', b'r', b'e', b's', b'u', b'l', b't',
    0xc3, 0xaa, b'r', b'e', b't', b'u', b'r', b'n', b'_', b'a', b'l', b'l', 0xc3, 0xa6, b'l', b'i',
    b'm', b'i', b't', b's', 0x8a, 0xab, b'm', b'a', b'x', b'_', b'q', b'u', b'e', b'r', b'i', b'e',
    b's', b'2', 0xb4, b'm', b'a', b'x', b'_', b'd', b'e', b'p', b'e', b'n', b'd', b'e', b'n', b'c',
    b'y', b'_', b'd', b'e', b'p', b't', b'h', 0x0a, 0xb7, b'm', b'a', b'x', b'_', b'e', b'x', b'e',
    b'c', b'u', b't', b'i', b'o', b'n', b'_', b't', b'i', b'm', b'e', b'_', b's', b'e', b'c', b's',
    0x1e, 0xaf, b'm', b'a', b'x', b'_', b'r', b'e', b's', b'u', b'l', b't', b'_', b's', b'i', b'z',
    b'e', 0xce, 0x00, 0xa0, 0x00, 0x00, 0xb1, b'm', b'a', b'x', b'_', b'n', b'e', b's', b't', b'i',
    b'n', b'g', b'_', b'd', b'e', b'p', b't', b'h', 0x04, 0xae, b'm', b'a', b'x', b'_', b'i', b't',
    b'e', b'r', b'a', b't', b'i', b'o', b'n', b's', 0xcd, 0x03, 0xe8, 0xb1, b'm', b'a', b'x', b'_',
    b't', b'o', b't', b'a', b'l', b'_', b'q', b'u', b'e', b'r', b'i', b'e', b's', 0xcd, 0x27, 0x10,
    0xae, b'm', b'a', b'x', b'_', b't', b'o', b't', b'a', b'l', b'_', b'w', b'o', b'r', b'k', 0xce,
    0x00, 0x0f, b'B', 0x40, 0xad, b'm', b'a', b'x', b'_', b'p', b'a', b'g', b'e', b'_', b's', b'i',
    b'z', b'e', 0xce, 0x00, 0x01, 0x86, 0xa0, 0xaa, b'm', b'a', b'x', b'_', b'o', b'f', b'f', b's',
    b'e', b't', 0xce, 0x00, 0x0f, b'B', 0x40, 0xaf, b'r', b'e', b's', b'u', b'l', b't', b'_', b'e',
    b'n', b'c', b'o', b'd', b'i', b'n', b'g', 0xa4, b'n', b'a', b'm', b'e',
];

const LEGACY_NAMED_BATCH_RESPONSE: &[u8] = &[
    0x84, 0xa2, b'i', b'd', 0xa1, b'q', 0xa7, b'r', b'e', b's', b'u', b'l', b't', b's', 0x81, 0xa4,
    b'r', b'o', b'w', b's', 0x81, 0xa7, b'r', b'e', b'c', b'o', b'r', b'd', b's', 0x91, 0x82, 0xa2,
    b'i', b'd', 0x29, 0xa5, b'l', b'a', b'b', b'e', b'l', 0xa6, b'l', b'e', b'g', b'a', b'c', b'y',
    0xae, b'e', b'x', b'e', b'c', b'u', b't', b'i', b'o', b'n', b'_', b'p', b'l', b'a', b'n', 0x91,
    0x91, 0xa4, b'r', b'o', b'w', b's', 0xd9, 0x11, b'e', b'x', b'e', b'c', b'u', b't', b'i', b'o',
    b'n', b'_', b't', b'i', b'm', b'e', b'_', b'u', b's', 0x07,
];

const NORMALIZED_NAMED_BATCH_RESPONSE: &[u8] = &[
    0x84, 0xa2, b'i', b'd', 0xa1, b'q', 0xa7, b'r', b'e', b's', b'u', b'l', b't', b's', 0x81, 0xa4,
    b'r', b'o', b'w', b's', 0x81, 0xa7, b'r', b'e', b'c', b'o', b'r', b'd', b's', 0x91, 0x82, 0xa2,
    b'i', b'd', 0x29, 0xa5, b'l', b'a', b'b', b'e', b'l', 0xa6, b'l', b'e', b'g', b'a', b'c', b'y',
    0xae, b'e', b'x', b'e', b'c', b'u', b't', b'i', b'o', b'n', b'_', b'p', b'l', b'a', b'n', 0x91,
    0x91, 0xa4, b'r', b'o', b'w', b's', 0xb1, b'e', b'x', b'e', b'c', b'u', b't', b'i', b'o', b'n',
    b'_', b't', b'i', b'm', b'e', b'_', b'u', b's', 0x07,
];

const CLIENT_RS: &str = include_str!("../client.rs");
const CV_MOD_RS: &str = include_str!("../connect_variants/mod.rs");
const CV_CONNECT_LOCAL_RS: &str = include_str!("../connect_variants/connect_local.rs");
const CV_CONNECT_PLAIN_RS: &str = include_str!("../connect_variants/connect_plain.rs");
const CV_CONNECT_WS_RS: &str = include_str!("../connect_variants/connect_ws.rs");
const CV_CONNECT_WS_BROWSER_RS: &str = include_str!("../connect_variants/connect_ws_browser.rs");
const CV_OPTIONS_MOD_RS: &str = include_str!("../connect_variants/options/mod.rs");
const CV_OPTIONS_LOCAL_RS: &str = include_str!("../connect_variants/options/local.rs");
const CV_OPTIONS_PLAIN_RS: &str = include_str!("../connect_variants/options/plain.rs");
const CV_OPTIONS_RESUME_RS: &str = include_str!("../connect_variants/options/resume.rs");
const CV_OPTIONS_BROWSER_RS: &str = include_str!("../connect_variants/options/browser.rs");
const CV_OPTIONS_RESUME_LOCAL_RS: &str =
    include_str!("../connect_variants/options/resume_local.rs");
const CV_RESUME_MOD_RS: &str = include_str!("../connect_variants/resume/mod.rs");
const CV_RESUME_SHARED_RS: &str = include_str!("../connect_variants/resume/shared.rs");
const CV_RESUME_TLS_RS: &str = include_str!("../connect_variants/resume/tls.rs");
const CV_RESUME_WS_RS: &str = include_str!("../connect_variants/resume/ws.rs");
const CV_RESUME_LOCAL_RS: &str = include_str!("../connect_variants/resume/local.rs");
const CV_RESUME_PLAIN_RS: &str = include_str!("../connect_variants/resume/plain.rs");
const CV_RESUME_WS_BROWSER_RS: &str = include_str!("../connect_variants/resume/ws_browser.rs");
const TOKEN_ADMIN_RS: &str = include_str!("../token/admin.rs");
const TOKEN_ENDPOINT_RS: &str = include_str!("../token/endpoint.rs");
const TOKEN_HTTP_CLIENT_RS: &str = include_str!("../token/http_client.rs");
const TOKEN_LOGIN_RS: &str = include_str!("../token/login.rs");
const TOKEN_MOD_RS: &str = include_str!("../token/mod.rs");
const TOKEN_VIEWS_RS: &str = include_str!("../token/views.rs");
const TOKEN_WS_RS: &str = include_str!("../token/ws.rs");

#[test]
fn captured_named_batch_fixture_normalizes_at_the_typed_ffi_boundary() {
    let request: core::BatchRequest = rmp_serde::from_slice(LEGACY_NAMED_BATCH_REQUEST)
        .expect("native FFI accepts the captured legacy named request");
    assert_eq!(request.id.as_str(), Some("q"));
    assert!(request.queries.contains_key("rows"));
    let response = rmp_serde::from_slice::<core::BatchResponse>(LEGACY_NAMED_BATCH_RESPONSE)
        .expect("native FFI accepts the captured legacy named response");
    assert_eq!(response.results["rows"].records.len(), 1);
    assert_eq!(
        response.results["rows"].records[0].get_value_i64("id"),
        Some(41)
    );
    assert_eq!(
        response.results["rows"].records[0].get_value_str("label"),
        Some("legacy")
    );
    let named_request = rmp_serde::to_vec_named(&request).expect("encode normalized named request");
    assert_eq!(named_request, NORMALIZED_NAMED_BATCH_REQUEST);
    let decoded_normalized: core::BatchRequest =
        rmp_serde::from_slice(&named_request).expect("decode normalized named request");
    assert_eq!(
        rmp_serde::to_vec_named(&decoded_normalized).expect("re-encode normalized named request"),
        named_request,
        "named FFI normalization is idempotent"
    );
    let named_output = rmp_serde::to_vec_named(&response).expect("encode named FFI output");
    assert_eq!(named_output, NORMALIZED_NAMED_BATCH_RESPONSE);
    let decoded_output: core::BatchResponse =
        rmp_serde::from_slice(&named_output).expect("decode normalized named response");
    assert_eq!(
        rmp_serde::to_vec_named(&decoded_output).expect("re-encode normalized named response"),
        named_output,
        "named FFI output normalization is idempotent"
    );
    let error = DbResponse::Error {
        code: "x".to_owned(),
        message: "y".to_owned(),
    };
    let bytes = rmp_serde::to_vec_named(&error).expect("encode native error");
    assert_eq!(
        bytes,
        [
            0x83, 0xa4, 0x6b, 0x69, 0x6e, 0x64, 0xa5, 0x65, 0x72, 0x72, 0x6f, 0x72, 0xa4, 0x63,
            0x6f, 0x64, 0x65, 0xa1, 0x78, 0xa7, 0x6d, 0x65, 0x73, 0x73, 0x61, 0x67, 0x65, 0xa1,
            0x79,
        ]
    );
}

/// Bounded hex preview of decoder input, so a CI decode failure names its
/// bytes from the log alone.
fn hex_bounded(bytes: &[u8]) -> String {
    let mut hex: Vec<String> = bytes
        .iter()
        .take(96)
        .map(|byte| format!("{byte:02x}"))
        .collect();
    if bytes.len() > 96 {
        hex.push("...".to_owned());
    }
    hex.join(" ")
}

/// Named input leg: the complete subscription batch request is built with
/// the Rust query builder (as the real client builds it), encoded with the
/// named encoder the FFI decodes, and must survive the addon's
/// `execute`-path deserialization unchanged. Counterexample caught: an FFI
/// or codec change that drops the repo-qualified subscribe source, mangles
/// the u64::MAX unsubscribe id, or reorders the alias map.
#[test]
fn builder_named_subscription_batch_request_decodes_at_the_ffi_boundary() {
    let mut batch = core::builder::batch::Batch::new();
    batch.id("gx");
    batch.subscribe(
        "sub",
        core::builder::batch::Subscribe::table(TableRef::with_repo("main", "items")).build(),
    );
    batch.unsubscribe("unsub", u64::MAX);
    let request = batch.build();
    let named = rmp_serde::to_vec_named(&request).expect("encode the builder-built named request");
    let decoded: core::BatchRequest = rmp_serde::from_slice(&named).unwrap_or_else(|error| {
        panic!(
            "native FFI decode of the builder-built subscription request failed ({error}); \
             input hex: {}",
            hex_bounded(&named)
        )
    });
    assert_eq!(decoded.id.as_str(), Some("gx"));
    assert!(decoded.queries.contains_key("sub"));
    assert!(decoded.queries.contains_key("unsub"));
    match &decoded.queries["sub"].op {
        BatchOp::Subscribe(subscribe) => {
            assert_eq!(subscribe.subscribe.len(), 1, "one subscription source");
            assert_eq!(
                subscribe.subscribe[0].table,
                TableRef::with_repo("main", "items"),
                "repo-qualified source kept"
            );
        }
        other => panic!("alias 'sub' must carry a subscribe op, got {other:?}"),
    }
    match &decoded.queries["unsub"].op {
        BatchOp::Unsubscribe(unsubscribe) => {
            assert_eq!(unsubscribe.unsubscribe, u64::MAX, "max id kept unsigned");
        }
        other => panic!("alias 'unsub' must carry an unsubscribe op, got {other:?}"),
    }
    assert_eq!(
        rmp_serde::to_vec_named(&decoded).expect("re-encode normalized named request"),
        named,
        "named FFI normalization is idempotent"
    );
}

/// Named output leg: the whole local batch response Buffer the addon hands
/// to JS is built as a real `BatchResponse` value (granted subscribe,
/// cap-refusal subscribe, max-id unsubscribe echo, plus an ordinary row
/// alias), encoded with the same named encoder the FFI decoder expects,
/// decoded through the FFI path, and checked against independently written
/// expected named values — marker map, `sources_count`, `sub`, and the max
/// id in the named `ff` integer form (never a uint64 marker or decimal
/// text). Counterexample caught: an FFI serializer that puts a grant
/// lookalike inside `records`, drops or renames an alias field, widens the
/// id to a `cf`-prefixed uint64, or reorders the value map.
#[test]
fn named_grant_batch_response_is_the_local_ffi_buffer_twin() {
    let legacy: core::BatchResponse = rmp_serde::from_slice(LEGACY_NAMED_BATCH_RESPONSE)
        .expect("the legacy named row twin decodes");
    let ordinary_row = legacy.results["rows"].records[0].clone();
    let mut results = TMap::default();
    results.insert(
        "sub".to_owned(),
        QueryResult {
            records: Vec::new(),
            value: Some(SubscribeGrant::granted(1, 7).to_named_value()),
            ..Default::default()
        },
    );
    results.insert(
        "capped".to_owned(),
        QueryResult {
            records: Vec::new(),
            value: Some(SubscribeGrant::refused(1, "cap reached".to_owned()).to_named_value()),
            ..Default::default()
        },
    );
    results.insert(
        "unsub".to_owned(),
        QueryResult {
            records: Vec::new(),
            value: Some(UnsubscribeGrant::new(u64::MAX).to_named_value()),
            ..Default::default()
        },
    );
    results.insert(
        "rd".to_owned(),
        QueryResult {
            records: vec![ordinary_row.clone()],
            value: None,
            ..Default::default()
        },
    );
    let built = core::BatchResponse {
        id: "gx".into(),
        results,
        execution_plan: Vec::new(),
        edge_provenance: TMap::default(),
        execution_time_us: 0,
        transaction: None,
        interner_delta: TMap::default(),
    };
    let input = rmp_serde::to_vec_named(&built).expect("encode the built named response");
    let decoded: core::BatchResponse = rmp_serde::from_slice(&input).unwrap_or_else(|error| {
        panic!(
            "native FFI decode of the built grant response failed ({error}); input hex: {}",
            hex_bounded(&input)
        )
    });
    let named_output = rmp_serde::to_vec_named(&decoded).expect("encode named FFI output");
    assert_eq!(named_output, input, "decode-then-re-encode is the identity");
    for alias in ["sub", "capped", "unsub"] {
        assert_eq!(
            decoded.results[alias].records.len(),
            0,
            "{alias} must not fabricate records"
        );
    }
    assert_eq!(
        decoded.results["rd"].records.len(),
        1,
        "ordinary alias keeps its row"
    );
    assert_eq!(
        decoded.results["rd"].records[0].get_value_i64("id"),
        Some(41)
    );
    assert_eq!(
        decoded.results["rd"].records[0].get_value_str("label"),
        Some("legacy")
    );
    let sub = decoded.results["sub"]
        .value
        .as_ref()
        .expect("granted value slot present");
    assert_eq!(
        sub.get("subscription_grant")
            .and_then(|value| value.as_bool()),
        Some(true)
    );
    assert_eq!(
        sub.get("sources_count").and_then(|value| value.as_i64()),
        Some(1)
    );
    assert_eq!(sub.get("sub").and_then(|value| value.as_i64()), Some(7));
    assert!(
        sub.get("error").is_none(),
        "granted alias carries no error text"
    );
    let capped = decoded.results["capped"]
        .value
        .as_ref()
        .expect("cap-refusal value slot present");
    assert_eq!(
        capped
            .get("subscription_grant")
            .and_then(|value| value.as_bool()),
        Some(true)
    );
    assert_eq!(
        capped.get("sources_count").and_then(|value| value.as_i64()),
        Some(1)
    );
    assert_eq!(
        capped.get("error").and_then(|value| value.as_str()),
        Some("cap reached")
    );
    assert!(capped.get("sub").is_none(), "cap refusal carries no id");
    let echo = decoded.results["unsub"]
        .value
        .as_ref()
        .expect("unsubscribe value slot present");
    assert_eq!(
        echo.get("unsubscribe_grant")
            .and_then(|value| value.as_bool()),
        Some(true)
    );
    assert_eq!(
        echo.get("sub_id").and_then(|value| value.as_i64()),
        Some(-1),
        "max id stays the named ff cast"
    );
    let granted = rmp_serde::to_vec_named(&SubscribeGrant::granted(1, 7).to_named_value())
        .expect("encode granted twin");
    let refused = rmp_serde::to_vec_named(
        &SubscribeGrant::refused(1, "cap reached".to_owned()).to_named_value(),
    )
    .expect("encode refused twin");
    let echo_bytes = rmp_serde::to_vec_named(&UnsubscribeGrant::new(u64::MAX).to_named_value())
        .expect("encode unsubscribe twin");
    for twin in [&granted, &refused, &echo_bytes] {
        assert!(
            named_output
                .windows(twin.len())
                .any(|window| window == *twin),
            "local buffer carries the legacy named grant bytes"
        );
    }
    assert!(
        !named_output
            .windows(9)
            .any(|window| window[0] == 0xcf && window[1..].iter().all(|&byte| byte == 0xff)),
        "max sub id must stay the named ff cast, not a uint64 marker"
    );
    assert!(
        !named_output
            .windows(20)
            .any(|window| window == b"18446744073709551615".as_ref()),
        "max sub id must not appear as decimal text"
    );
}

fn key_set(bytes: &[u8]) -> Vec<String> {
    let map: BTreeMap<String, IgnoredAny> =
        rmp_serde::from_slice(bytes).expect("view decodes as a string-keyed map");
    map.into_keys().collect()
}

fn sorted(keys: &[&str]) -> Vec<String> {
    let mut keys: Vec<String> = keys.iter().map(|key| (*key).to_owned()).collect();
    keys.sort();
    keys
}

#[test]
fn created_token_view_wire_shape_is_named_and_not_an_error_marker() {
    let _ = views::CreatedTokenView::from_created;
    let view = views::CreatedTokenView {
        id: "abc".to_owned(),
        token: Zeroizing::new("shk1.secret".to_owned()),
        label: "ci".to_owned(),
        owner: "admin".to_owned(),
        mode: core::ApiTokenMode::ReadWrite,
        channels: core::ApiTokenChannels::Both,
        databases: Some(vec!["prod".to_owned()]),
        created_at_ns: 1,
        expires_at_ns: 2,
    };
    let bytes = rmp_serde::to_vec_named(&view).expect("encode created token view");
    assert_eq!(
        key_set(&bytes),
        sorted(&[
            "id",
            "token",
            "label",
            "owner",
            "mode",
            "channels",
            "databases",
            "created_at_ns",
            "expires_at_ns",
        ])
    );
    assert_eq!(bytes[0], 0x89);
    assert_eq!(&bytes[1..4], [0xa2, b'i', b'd']);
    assert_ne!(
        &bytes[..12],
        [0x83, 0xa4, 0x6b, 0x69, 0x6e, 0x64, 0xa5, 0x65, 0x72, 0x72, 0x6f, 0x72]
    );
}

#[test]
fn login_view_wire_shape_has_binary_id_and_is_not_an_error_marker() {
    let _ = views::LoginView::from_outcome;
    let id: [u8; 16] = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];
    let view = views::LoginView {
        token: Zeroizing::new("shk1.secret".to_owned()),
        id,
        owner: "admin".to_owned(),
        label: "http-login".to_owned(),
        mode: core::LoginMode::ReadOnly,
        channels: core::LoginChannels::Rest,
        databases: None,
        created_at_ns: 1,
        expires_at_ns: 2,
    };
    let bytes = rmp_serde::to_vec_named(&view).expect("encode login view");
    assert_eq!(
        key_set(&bytes),
        sorted(&[
            "token",
            "id",
            "owner",
            "label",
            "mode",
            "channels",
            "databases",
            "created_at_ns",
            "expires_at_ns",
        ])
    );
    assert_eq!(bytes[0], 0x89);
    assert_eq!(&bytes[1..7], [0xa5, b't', b'o', b'k', b'e', b'n']);
    assert!(bytes
        .windows(18)
        .any(|window| window[0] == 0xc4 && window[1] == 0x10 && window[2..] == id));
}

fn derive_lines_with_debug(source: &str) -> Vec<&str> {
    source
        .lines()
        .filter(|line| line.contains("derive(") && line.contains("Debug"))
        .collect()
}

#[test]
fn option_and_view_sources_never_derive_debug() {
    for (name, source) in [
        ("client.rs", CLIENT_RS),
        ("connect_variants/mod.rs", CV_MOD_RS),
        ("connect_variants/connect_local.rs", CV_CONNECT_LOCAL_RS),
        ("connect_variants/connect_plain.rs", CV_CONNECT_PLAIN_RS),
        ("connect_variants/connect_ws.rs", CV_CONNECT_WS_RS),
        ("connect_variants/options/mod.rs", CV_OPTIONS_MOD_RS),
        ("connect_variants/options/local.rs", CV_OPTIONS_LOCAL_RS),
        ("connect_variants/options/plain.rs", CV_OPTIONS_PLAIN_RS),
        ("connect_variants/options/resume.rs", CV_OPTIONS_RESUME_RS),
        ("connect_variants/options/browser.rs", CV_OPTIONS_BROWSER_RS),
        (
            "connect_variants/options/resume_local.rs",
            CV_OPTIONS_RESUME_LOCAL_RS,
        ),
        (
            "connect_variants/connect_ws_browser.rs",
            CV_CONNECT_WS_BROWSER_RS,
        ),
        ("connect_variants/resume/mod.rs", CV_RESUME_MOD_RS),
        ("connect_variants/resume/shared.rs", CV_RESUME_SHARED_RS),
        ("connect_variants/resume/tls.rs", CV_RESUME_TLS_RS),
        ("connect_variants/resume/ws.rs", CV_RESUME_WS_RS),
        ("connect_variants/resume/local.rs", CV_RESUME_LOCAL_RS),
        ("connect_variants/resume/plain.rs", CV_RESUME_PLAIN_RS),
        (
            "connect_variants/resume/ws_browser.rs",
            CV_RESUME_WS_BROWSER_RS,
        ),
        ("token/admin.rs", TOKEN_ADMIN_RS),
        ("token/endpoint.rs", TOKEN_ENDPOINT_RS),
        ("token/http_client.rs", TOKEN_HTTP_CLIENT_RS),
        ("token/login.rs", TOKEN_LOGIN_RS),
        ("token/mod.rs", TOKEN_MOD_RS),
        ("token/views.rs", TOKEN_VIEWS_RS),
        ("token/ws.rs", TOKEN_WS_RS),
    ] {
        assert!(
            derive_lines_with_debug(source).is_empty(),
            "{name} derives Debug"
        );
    }
}

#[test]
fn secret_bearing_sources_protect_their_secrets() {
    for (name, source) in [
        ("token/http_client.rs", TOKEN_HTTP_CLIENT_RS),
        ("token/ws.rs", TOKEN_WS_RS),
        ("token/login.rs", TOKEN_LOGIN_RS),
        ("connect_variants/connect_local.rs", CV_CONNECT_LOCAL_RS),
        ("connect_variants/connect_plain.rs", CV_CONNECT_PLAIN_RS),
        ("connect_variants/resume/shared.rs", CV_RESUME_SHARED_RS),
        (
            "connect_variants/connect_ws_browser.rs",
            CV_CONNECT_WS_BROWSER_RS,
        ),
        ("connect_variants/resume/local.rs", CV_RESUME_LOCAL_RS),
        ("connect_variants/resume/plain.rs", CV_RESUME_PLAIN_RS),
        (
            "connect_variants/resume/ws_browser.rs",
            CV_RESUME_WS_BROWSER_RS,
        ),
    ] {
        assert!(source.contains("secrets::protect"), "{name} lacks protect");
    }
}
