//! Tests for the REST dispatcher's operation-surface gating and dispatch.

use std::sync::Arc;

use shamir_collections::TMap;
use shamir_connect::common::handle::SessionIdentity;
use shamir_connect::server::conn_services::ConnectionServices;
use shamir_connect::server::dispatch::{HandlerFuture, RequestHandler};
use shamir_connect::server::session::Session;
use shamir_query_types::batch::{BatchLimits, BatchOp, BatchRequest, QueryEntry};
use shamir_query_types::read::OpSlot;
use shamir_query_types::subscribe::{DeliverMode, SubscribeOp, SubscriptionSource};
use shamir_query_types::wire::codec::wire_encode;
use shamir_query_types::wire::{DbRequest, CURRENT_QUERY_LANG_VERSION};
use shamir_query_types::TableRef;
use shamir_transport_http::{
    RestDispatchError, RestDispatcher, RestUnsupportedOperation, VerifiedRestSession,
};

use super::super::RestDispatcherImpl;

const AUDIENCE: &str = "rest:localhost:8443";

/// Handler stub: any dispatched request yields the fixed reply.
struct StubHandler;

impl RequestHandler for StubHandler {
    fn handle<'a>(
        &'a self,
        _session: &'a Session,
        _req: &'a [u8],
        _conn: &'a ConnectionServices,
    ) -> HandlerFuture<'a> {
        Box::pin(async move { Ok(vec![0xa0]) })
    }
}

struct Fixture {
    dispatcher: RestDispatcherImpl,
    session: VerifiedRestSession,
    _dir: tempfile::TempDir,
}

fn build() -> Fixture {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let user_dir = Arc::new(
        crate::user_directory::FjallUserDirectory::open(dir.path().join("users"))
            .expect("open user dir"),
    );
    user_dir
        .insert_with_scope("alice".to_string(), test_user_record(), None)
        .expect("insert user");
    let mut state = None;
    for (_, candidate) in user_dir.list_all().expect("list users") {
        if candidate.username == "alice" {
            state = Some(candidate);
        }
    }
    let state = state.expect("alice in directory");
    let session = VerifiedRestSession {
        internal_identity: SessionIdentity::from_bytes([1u8; 32]),
        user_id: state.user_id,
        credential_id: String::new(),
        audience: AUDIENCE.to_owned(),
    };
    let dispatcher = RestDispatcherImpl::new(Arc::new(StubHandler), Arc::clone(&user_dir));
    Fixture {
        dispatcher,
        session,
        _dir: dir,
    }
}

fn test_user_record() -> shamir_connect::server::user_record::UserRecord {
    let kdf = shamir_connect::common::kdf_params::KdfParams {
        memory_kb: 19_456,
        time: 2,
        parallelism: 1,
        argon2_version: 0x13,
    };
    let derived =
        shamir_connect::common::scram::DerivedKeys::derive(b"correct horse", &[0x42u8; 16], &kdf)
            .expect("derive scram keys");
    shamir_connect::server::user_record::UserRecord {
        salt: [0x42u8; 16],
        stored_key: derived.stored_key,
        server_key: derived.server_key,
        kdf_params: kdf,
        tickets_invalid_before_ns: 0,
    }
}

fn block_on<F: std::future::Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime")
        .block_on(future)
}

fn dispatch(fixture: &Fixture, body: &[u8]) -> Result<Vec<u8>, RestDispatchError> {
    block_on(RestDispatcher::dispatch(
        &fixture.dispatcher,
        &fixture.session,
        7,
        body,
    ))
}

fn encode(request: &DbRequest) -> Vec<u8> {
    wire_encode(request).expect("encode request")
}

fn subscribe_batch() -> BatchRequest {
    let source = SubscriptionSource {
        table: TableRef {
            repo: "main".into(),
            table: "users".into(),
        },
        filter: None,
        events: Default::default(),
    };
    let mut queries: TMap<OpSlot, QueryEntry> = Default::default();
    queries.insert(
        OpSlot(0),
        QueryEntry {
            op: BatchOp::Subscribe(SubscribeOp {
                subscribe: vec![source],
                deliver: DeliverMode::Records,
                initial: false,
                from_version: None,
            }),
            return_result: true,
            after: Vec::new(),
            when: None,
            abort_on_skip: false,
        },
    );
    BatchRequest {
        id: 1,
        name: None,
        transactional: false,
        isolation: None,
        visibility_wait: None,
        durability: None,
        index_visibility: None,
        queries,
        return_all: true,
        return_only: None,
        limits: BatchLimits::default(),
        interner_epochs: Default::default(),
        scopes: Vec::new(),
    }
}

#[test]
fn ping_dispatches_to_the_handler() {
    let fixture = build();
    assert_eq!(
        dispatch(&fixture, &encode(&DbRequest::Ping)).expect("dispatch ok"),
        vec![0xa0]
    );
}

#[test]
fn auth_key_administration_is_unsupported() {
    let fixture = build();
    assert_eq!(
        dispatch(
            &fixture,
            &encode(&DbRequest::ListAuthKeys { for_user: None })
        ),
        Err(RestDispatchError::Unsupported(
            RestUnsupportedOperation::CredentialAdministration
        ))
    );
    assert_eq!(
        dispatch(
            &fixture,
            &encode(&DbRequest::RevokeAuthKey {
                for_user: None,
                kid: "k".into(),
            })
        ),
        Err(RestDispatchError::Unsupported(
            RestUnsupportedOperation::CredentialAdministration
        ))
    );
}

#[test]
fn transactions_are_unsupported() {
    let fixture = build();
    assert_eq!(
        dispatch(
            &fixture,
            &encode(&DbRequest::TxBegin {
                query_version: CURRENT_QUERY_LANG_VERSION,
                db: "default".into(),
                repo: "main".into(),
                isolation: None,
            })
        ),
        Err(RestDispatchError::Unsupported(
            RestUnsupportedOperation::Transaction
        ))
    );
}

#[test]
fn garbage_body_is_invalid_request() {
    let fixture = build();
    assert_eq!(
        dispatch(&fixture, &[0xff]),
        Err(RestDispatchError::InvalidRequest)
    );
}

#[test]
fn batch_with_subscribe_op_is_unsupported() {
    let fixture = build();
    assert_eq!(
        dispatch(
            &fixture,
            &encode(&DbRequest::Execute {
                query_version: CURRENT_QUERY_LANG_VERSION,
                db: "default".into(),
                batch: subscribe_batch(),
            })
        ),
        Err(RestDispatchError::Unsupported(
            RestUnsupportedOperation::Subscription
        ))
    );
}

#[test]
fn missing_directory_user_is_internal() {
    let fixture = build();
    let stranger = VerifiedRestSession {
        internal_identity: SessionIdentity::from_bytes([2u8; 32]),
        user_id: [0x99; 16],
        credential_id: String::new(),
        audience: AUDIENCE.to_owned(),
    };
    let result = block_on(RestDispatcher::dispatch(
        &fixture.dispatcher,
        &stranger,
        7,
        &encode(&DbRequest::Ping),
    ));
    assert_eq!(result, Err(RestDispatchError::Internal));
}
