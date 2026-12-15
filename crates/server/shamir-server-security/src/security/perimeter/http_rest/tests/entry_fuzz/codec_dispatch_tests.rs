use std::sync::{Arc, Mutex};

use bytes::Bytes;
use shamir_connect::server::audit_chain::{
    AuditAppender, AuditChain, AuditChainWriter, AuditEntry,
};
use shamir_connect::server::token::{Endpoint, OwnerFloors, TokenChannels, TokenMode, Verified};
use shamir_connect::server::TokenSessionStore;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::write::{doc, insert};
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::wire::preflight::{encode_reply, BodyCodec};
use shamir_query_types::wire::{DbRequest, DbResponse, CURRENT_QUERY_LANG_VERSION};
use shamir_transport_http::{ExecStatus, RequestMetadata, RestExecutor};
use tempfile::TempDir;
use zeroize::Zeroizing;

use crate::config::TokensConfig;
use crate::http_rest::{RestHandler, ScopedHandler};
use crate::security::tokens::{NewToken, TokenService, TokenServiceOptions};

const NOW: u64 = 20_000_000_000;

const NUMERIC_PING: &[u8] = &[0x00];
const NUMERIC_MALFORMED: &[u8] = &[0x81, 0x63, 0xc0];
const UNCLASSIFIABLE: &[u8] = &[0x80];

struct Owners;
impl OwnerFloors for Owners {
    fn floor_if_present(&self, _: &[u8; 16]) -> Option<u64> {
        Some(0)
    }
}

#[derive(Default)]
struct Audit(Mutex<Vec<AuditEntry>>);
impl AuditAppender for Audit {
    fn append_entry(&self, entry: &AuditEntry) -> Result<(), std::io::Error> {
        self.0.lock().expect("audit entries").push(entry.clone());
        Ok(())
    }
    fn checkpoint(&self, _: u64, _: &[u8; 32]) -> Result<(), std::io::Error> {
        Ok(())
    }
}

/// A handler double: records the codec each invocation received and encodes
/// the Pong reply in exactly that codec, so the reply bytes prove the codec
/// actually reached the native dispatch.
#[derive(Clone, Default)]
struct CodecSpy {
    observed: Arc<Mutex<Vec<BodyCodec>>>,
}
impl CodecSpy {
    fn record(&self, codec: BodyCodec) {
        self.observed.lock().expect("observed codecs").push(codec);
    }
    fn codecs(&self) -> Vec<BodyCodec> {
        self.observed.lock().expect("observed codecs").clone()
    }
    fn scoped(&self) -> ScopedHandler {
        let spy = self.clone();
        ScopedHandler::with_handler(Arc::new(move |_, _, _, codec| {
            spy.record(codec);
            let reply = encode_reply(&DbResponse::Pong, codec).map_err(|error| error.to_string());
            Box::pin(async move { reply })
        }))
    }
}

async fn fixture(
    spy: CodecSpy,
    mode: TokenMode,
    databases: Option<Vec<String>>,
) -> (TempDir, RestHandler, Verified) {
    let temp = TempDir::new().expect("tempdir");
    let service = Arc::new(
        TokenService::open(TokenServiceOptions {
            data_dir: temp.path().to_path_buf(),
            token_key: Zeroizing::new([3; 32]),
            owners: Arc::new(Owners),
            sessions: Arc::new(TokenSessionStore::new()),
            audit: Arc::new(AuditChainWriter::new(
                AuditChain::new([2; 32]),
                Arc::new(Audit::default()),
            )),
            config: TokensConfig::default(),
            read_only_node: false,
            clock: Arc::new(|| Some(NOW)),
        })
        .await
        .expect("token service"),
    );
    let created = service
        .create(NewToken {
            owner_user_id: [7; 16],
            owner_roles: vec!["reader".into()],
            label: "codec-dispatch-test".into(),
            ttl_secs: Some(60),
            mode,
            channels: TokenChannels::Rest,
            databases,
        })
        .await
        .expect("create token");
    let grant = service
        .verify(created.token.as_bytes(), Endpoint::Rest, NOW)
        .expect("verify token");
    let executor = RestHandler::with_scoped_handler(
        Arc::clone(&service),
        spy.scoped(),
        Arc::new(|| Some(NOW)),
        Arc::new(|_| "alice".to_owned()),
    );
    (temp, executor, grant)
}

fn numeric_bytes(value: &DbResponse) -> Bytes {
    Bytes::from(wire_encode(value).expect("encode numeric response"))
}

fn numeric_request(request: &DbRequest) -> Bytes {
    Bytes::from(wire_encode(request).expect("encode numeric request"))
}

fn invalid_request_error() -> DbResponse {
    DbResponse::Error {
        code: "invalid_request".into(),
        message: "invalid_request".into(),
    }
}

#[tokio::test]
async fn numeric_ping_replies_with_byte_identical_numeric_pong() {
    let spy = CodecSpy::default();
    let (_temp, executor, grant) = fixture(spy.clone(), TokenMode::ReadWrite, None).await;

    let ping = numeric_request(&DbRequest::Ping);
    let outcome = executor.execute(&grant, ping).await;
    assert!(matches!(outcome.status, ExecStatus::Ok));
    assert_eq!(outcome.body, numeric_bytes(&DbResponse::Pong));
    assert_eq!(spy.codecs(), vec![BodyCodec::Numeric]);
}

#[tokio::test]
async fn numeric_ping_dispatches_numeric_and_mirrors_numeric_pong() {
    let spy = CodecSpy::default();
    let (_temp, executor, grant) = fixture(spy.clone(), TokenMode::ReadWrite, None).await;

    let outcome = executor
        .execute(&grant, Bytes::from_static(NUMERIC_PING))
        .await;
    assert!(matches!(outcome.status, ExecStatus::Ok));
    assert_eq!(outcome.body.as_ref(), NUMERIC_PING);
    assert_eq!(
        outcome.body.as_ref(),
        wire_encode(&DbResponse::Pong)
            .expect("encode numeric pong")
            .as_slice()
    );
    assert_eq!(spy.codecs(), vec![BodyCodec::Numeric]);
}

#[tokio::test]
async fn bodyless_ping_numeric_selector_overrides_synthetic_numeric_ping_codec() {
    let spy = CodecSpy::default();
    let (_temp, executor, grant) = fixture(spy.clone(), TokenMode::ReadWrite, None).await;
    let metadata = RequestMetadata {
        body_codec_values: vec![b"numeric".to_vec()],
        bodyless: true,
        selector_eligible: true,
        request_body: None,
    };

    let outcome = executor
        .execute_with_metadata(&grant, numeric_request(&DbRequest::Ping), metadata)
        .await;
    assert!(matches!(outcome.status, ExecStatus::Ok));
    assert_eq!(
        outcome.body.as_ref(),
        wire_encode(&DbResponse::Pong)
            .expect("encode numeric Pong")
            .as_slice()
    );
    assert_eq!(spy.codecs(), vec![BodyCodec::Numeric]);
}

#[tokio::test]
async fn bodyless_ping_invalid_selector_is_status_only_bad_request() {
    let spy = CodecSpy::default();
    let (_temp, executor, grant) = fixture(spy.clone(), TokenMode::ReadWrite, None).await;
    let metadata = RequestMetadata {
        body_codec_values: vec![b"other".to_vec()],
        bodyless: true,
        selector_eligible: true,
        request_body: None,
    };

    let outcome = executor
        .execute_with_metadata(&grant, numeric_request(&DbRequest::Ping), metadata)
        .await;
    assert!(matches!(outcome.status, ExecStatus::BadRequest));
    assert!(outcome.body.is_empty());
    assert!(spy.codecs().is_empty());
}

#[tokio::test]
async fn numeric_scope_refusal_mirrors_numeric_error_bytes() {
    let spy = CodecSpy::default();
    let (_temp, executor, grant) = fixture(
        spy.clone(),
        TokenMode::ReadOnly,
        Some(vec!["inside".into()]),
    )
    .await;
    let write_batch = {
        let mut batch = Batch::new();
        batch.op("write", insert("items").row(doc()));
        batch.build()
    };
    let write = DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: "inside".into(),
        batch: write_batch,
    };
    let numeric_request = wire_encode(&write).expect("encode numeric write request");

    let outcome = executor.execute(&grant, Bytes::from(numeric_request)).await;
    assert!(matches!(outcome.status, ExecStatus::Forbidden));
    let expected = DbResponse::Error {
        code: "token_read_only".into(),
        message: "token_read_only".into(),
    };
    assert_eq!(
        outcome.body.as_ref(),
        wire_encode(&expected)
            .expect("encode numeric scope refusal")
            .as_slice()
    );
    let legacy_body =
        rmp_serde::to_vec_named(&expected).expect("legacy named scope error specimen");
    assert!(wire_decode::<DbResponse>(&legacy_body).is_err());
    assert!(spy.codecs().is_empty());
}

#[tokio::test]
async fn numeric_malformed_bytes_are_bad_request_with_numeric_invalid_request() {
    let spy = CodecSpy::default();
    let (_temp, executor, grant) = fixture(spy.clone(), TokenMode::ReadWrite, None).await;

    let outcome = executor
        .execute(&grant, Bytes::from_static(NUMERIC_MALFORMED))
        .await;
    assert!(matches!(outcome.status, ExecStatus::BadRequest));
    let response: DbResponse = wire_decode(&outcome.body).expect("numeric error body decodes");
    assert!(matches!(&response, DbResponse::Error { code, message }
        if code == "invalid_request" && message == "invalid_request"));
    let expected = invalid_request_error();
    let legacy_body = rmp_serde::to_vec_named(&expected).expect("legacy named refusal specimen");
    assert!(wire_decode::<DbResponse>(&legacy_body).is_err());
    assert!(spy.codecs().is_empty());
}

#[tokio::test]
async fn numeric_unclassifiable_root_answers_numeric_invalid_request_bytes() {
    let spy = CodecSpy::default();
    let (_temp, executor, grant) = fixture(spy.clone(), TokenMode::ReadWrite, None).await;

    let outcome = executor
        .execute(&grant, Bytes::from_static(UNCLASSIFIABLE))
        .await;
    assert!(matches!(outcome.status, ExecStatus::BadRequest));
    let expected = invalid_request_error();
    let legacy_body =
        rmp_serde::to_vec_named(&expected).expect("legacy named invalid-request specimen");
    assert!(wire_decode::<DbResponse>(&legacy_body).is_err());
    assert!(matches!(
        wire_decode::<DbResponse>(&outcome.body),
        Ok(DbResponse::Error { code, message })
            if code == "invalid_request" && message == "invalid_request"
    ));
    assert!(spy.codecs().is_empty());
}

#[tokio::test]
async fn numeric_scope_refusal_mirrors_numeric_error_bytes() {
    let spy = CodecSpy::default();
    let (_temp, executor, grant) = fixture(
        spy.clone(),
        TokenMode::ReadOnly,
        Some(vec!["inside".into()]),
    )
    .await;

    let write_batch = {
        let mut batch = Batch::new();
        batch.op("write", insert("items").row(doc()));
        batch.build()
    };
    let write = DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: "inside".into(),
        batch: write_batch,
    };
    let outcome = executor.execute(&grant, numeric_request(&write)).await;
    assert!(matches!(outcome.status, ExecStatus::Forbidden));
    let expected = DbResponse::Error {
        code: "token_read_only".into(),
        message: "token_read_only".into(),
    };
    let legacy_body =
        rmp_serde::to_vec_named(&expected).expect("legacy named scope error specimen");
    assert!(wire_decode::<DbResponse>(&legacy_body).is_err());
    assert!(matches!(
        wire_decode::<DbResponse>(&outcome.body),
        Ok(DbResponse::Error { code, message })
            if code == "token_read_only" && message == "token_read_only"
    ));
    assert!(spy.codecs().is_empty());
}
