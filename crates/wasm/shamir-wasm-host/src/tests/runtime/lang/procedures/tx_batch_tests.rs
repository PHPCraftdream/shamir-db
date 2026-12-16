use crate::gateway::db_gateway::{DbGateway, DbGatewayError};
use crate::{
    AdmissionPolicy, FnBatch, FnCtx, FunctionError, Params, ShamirFunction, TierMode, WasmEngine,
    WasmFunction, WasmLimits,
};
use shamir_lang::{compile, CompileOptions, Stage};
use shamir_query_builder::batch::Batch;
use shamir_query_builder::filter::value_eq;
use shamir_query_builder::query::Query;
use shamir_query_builder::shamir_query_types::batch::{
    BatchRequest, BatchResponse, TransactionInfo,
};
use shamir_query_builder::shamir_query_types::wire::codec::wire_decode;
use shamir_query_builder::val::{func, qref};
use shamir_query_builder::write::{doc, insert};
use shamir_types::types::common::{new_map, TMap};
use shamir_types::types::value::QueryValue;
use std::sync::{Arc, Mutex};

const SKIP_MESSAGE: &str = "batch reference did not resolve to the expected scalar";
const CONFLICT_MESSAGE: &str = "transactional batch aborted by a conflict";
const ABORT_MESSAGE: &str = "transactional batch aborted";
const INDETERMINATE_MESSAGE: &str = "transactional batch outcome is unknown";
const SECRET_REASON: &str = "private-table-value-must-not-leak";

const TX_REFERENCE_PLAN: &str = r#"@entry procedure p() -> i64 {
    let b0 = batch_read(batch_tx(), "source", "people", null);
    let b_un = batch_insert(b0, "plain_insert", "sink", { id: 7 });
    let b1 = batch_read(b_un, "target_read", "people", null);
    let b2 = batch_read(b1, "target_read_again", "people", null);
    const target_filter: { id: i64 } = {
        id: query_ref_field(b2, "target_read", 0, "id")
    };
    let b3 = batch_read(b2, "target_filter", "people", target_filter);
    const target_row: { id: i64 } = {
        id: query_ref_field(b3, "target_filter", 0, "id")
    };
    let b4 = batch_insert(b3, "target_insert", "sink", target_row);
    let response = db_execute(request(b4));
    return 1;
}"#;

/// Records the guest's exact bytes and serves independent canned protocol
/// responses, including malformed transaction envelopes.
struct RecordingDb {
    requests: Mutex<Vec<Vec<u8>>>,
    responses: Mutex<Vec<Vec<u8>>>,
}

#[async_trait::async_trait]
impl DbGateway for RecordingDb {
    async fn get(
        &self,
        _: &str,
        _: &str,
        _: QueryValue,
    ) -> Result<Option<QueryValue>, DbGatewayError> {
        Err(DbGatewayError::Execution("unused".into()))
    }

    async fn insert(&self, _: &str, _: &str, _: QueryValue) -> Result<QueryValue, DbGatewayError> {
        Err(DbGatewayError::Execution("unused".into()))
    }

    async fn query(
        &self,
        _: &str,
        _: &str,
        _: Option<QueryValue>,
    ) -> Result<Vec<QueryValue>, DbGatewayError> {
        Err(DbGatewayError::Execution("unused".into()))
    }

    async fn execute(&self, request: &[u8]) -> Result<Vec<u8>, DbGatewayError> {
        self.requests
            .lock()
            .expect("requests lock")
            .push(request.to_vec());
        let mut responses = self.responses.lock().expect("responses lock");
        if responses.is_empty() {
            return Err(DbGatewayError::Execution("no canned response".into()));
        }
        Ok(responses.remove(0))
    }
}

fn response_with_transaction(transaction: Option<QueryValue>) -> Vec<u8> {
    let transaction = transaction.map(|value| {
        let QueryValue::Map(fields) = value else {
            return TransactionInfo::aborted(0, "invalid");
        };
        match fields.get("status") {
            Some(QueryValue::Str(status)) if status == "committed" => {
                TransactionInfo::committed(0, 0, 0, true)
            }
            Some(QueryValue::Str(status)) if status == "indeterminate" => {
                TransactionInfo::indeterminate(0, 0, 0)
            }
            _ => TransactionInfo::aborted(
                0,
                fields
                    .get("reason")
                    .and_then(|value| match value {
                        QueryValue::Str(reason) => Some(reason.as_str()),
                        _ => None,
                    })
                    .unwrap_or("invalid"),
            ),
        }
    });
    rmp_serde::to_vec_named(&BatchResponse {
        id: QueryValue::Null,
        results: Default::default(),
        execution_plan: Vec::new(),
        execution_time_us: 0,
        edge_provenance: Default::default(),
        interner_delta: Default::default(),
        transaction,
    })
    .expect("canned response encodes")
}

/// A canned reply whose `transaction` member is an ARBITRARY value: the typed
/// `TransactionInfo` cannot express malformed shapes, so the malformed-shape
/// cases build the named reply map by hand (every other member is valid).
fn raw_response_with_transaction(transaction: Option<QueryValue>) -> Vec<u8> {
    let mut root = new_map();
    root.insert("id".to_string(), QueryValue::Null);
    root.insert("results".to_string(), QueryValue::Map(new_map()));
    root.insert("execution_plan".to_string(), QueryValue::List(Vec::new()));
    root.insert("execution_time_us".to_string(), QueryValue::Int(0));
    root.insert("edge_provenance".to_string(), QueryValue::Map(new_map()));
    root.insert("interner_delta".to_string(), QueryValue::Map(new_map()));
    if let Some(transaction) = transaction {
        root.insert("transaction".to_string(), transaction);
    }
    QueryValue::Map(root)
        .to_bytes()
        .expect("canned response encodes")
        .to_vec()
}

fn transaction(status: &str, reason: Option<QueryValue>, error: Option<&str>) -> QueryValue {
    let mut fields = new_map();
    fields.insert("status".to_string(), QueryValue::Str(status.to_string()));
    if let Some(reason) = reason {
        fields.insert("reason".to_string(), reason);
    }
    if let Some(error) = error {
        fields.insert("error".to_string(), QueryValue::Str(error.to_string()));
    }
    QueryValue::Map(fields)
}

fn gateway(responses: Vec<Vec<u8>>) -> Arc<RecordingDb> {
    Arc::new(RecordingDb {
        requests: Mutex::new(Vec::new()),
        responses: Mutex::new(responses),
    })
}

async fn compiled(source: &str) -> WasmFunction {
    let module = compile(
        source,
        &CompileOptions {
            stage: Stage::Procedures,
            ..CompileOptions::default()
        },
    )
    .expect("procedure source compiles");
    let engine = Arc::new(WasmEngine::new().expect("engine constructed"));
    let (function, _report) = WasmFunction::from_binary_admitted_blocking(
        engine,
        &module.wasm,
        WasmLimits::default(),
        TierMode::Auto,
        AdmissionPolicy::Load,
    )
    .await
    .expect("procedure module admitted and loaded");
    function
}

async fn call_with(
    function: &WasmFunction,
    db: Arc<RecordingDb>,
) -> Result<QueryValue, FunctionError> {
    let db_gateway: Arc<dyn DbGateway> = db;
    let ctx = FnCtx::new().with_db(db_gateway, "main".to_string());
    let empty: TMap<String, QueryValue> = TMap::default();
    function
        .call(&ctx, &FnBatch::new(), &Params::from_map(empty))
        .await
}

fn reference_guard(alias: &str) -> shamir_query_builder::shamir_query_types::filter::Filter {
    value_eq(func("value_nav/type_of", [qref(alias, "[0].id")]), "int")
}

fn native_tx_reference_plan() -> Batch {
    let mut batch = Batch::new();
    batch.transactional();
    batch.query("source", Query::from("people"));
    batch.insert(
        "plain_insert",
        insert("sink").row(
            doc()
                .set("id", 7_i64)
                .expect("native unguarded insert document builds"),
        ),
    );
    batch.query("target_read", Query::from("people"));
    batch.query("target_read_again", Query::from("people"));
    let referenced_read = batch.query(
        "target_filter",
        Query::from("people").where_eq("id", qref("target_read", "[0].id")),
    );
    batch
        .when(&referenced_read, reference_guard("target_read"))
        .abort_on_skip(&referenced_read);
    let guarded_insert = batch.insert(
        "target_insert",
        insert("sink").row(
            doc()
                .set("id", qref("target_filter", "[0].id"))
                .expect("native reference insert document builds"),
        ),
    );
    batch
        .when(&guarded_insert, reference_guard("target_filter"))
        .abort_on_skip(&guarded_insert);
    batch
}

fn assert_kind_two(error: &FunctionError, message: &str) {
    assert!(
        matches!(error, FunctionError::Compute(observed)
            if observed == &format!("shamir_call: compute error: guest invalid argument: {message}")),
        "expected exact kind-2 message {message:?}, got {error}"
    );
}

fn assert_kind_three(error: &FunctionError) {
    assert!(
        matches!(error, FunctionError::Compute(message)
            if message == "shamir_call: compute error: guest codec: arg"),
        "expected the existing kind-3 `arg` decode error, got {error}"
    );
}

#[tokio::test]
async fn transactional_reference_read_and_insert_match_native_builder_bytes() {
    let function = compiled(TX_REFERENCE_PLAN).await;
    let db = gateway(vec![response_with_transaction(Some(transaction(
        "committed",
        None,
        None,
    )))]);
    assert_eq!(
        call_with(&function, Arc::clone(&db))
            .await
            .expect("committed transactional reference plan succeeds"),
        QueryValue::Int(1)
    );

    let requests = db.requests.lock().expect("requests lock");
    assert_eq!(requests.len(), 1);
    let expected = native_tx_reference_plan()
        .to_msgpack()
        .expect("native transactional batch encodes");
    let expected_request: BatchRequest = wire_decode(&expected).expect("native request decodes");
    let expected_named_bytes = rmp_serde::to_vec_named(&expected_request)
        .expect("decoded native request encodes as named DTO");
    assert_eq!(
        requests[0], expected_named_bytes,
        "gateway receives exact named bytes from the native numeric transactional request"
    );
    let decoded: BatchRequest =
        rmp_serde::from_slice(&requests[0]).expect("gateway request is named BatchRequest");
    assert_eq!(
        decoded, expected_request,
        "gateway receives the same typed transactional request as the numeric native builder"
    );
    let queries = decoded.queries;
    let source = queries.get("source").expect("source alias exists");
    assert!(
        !source.abort_on_skip,
        "unguarded reference-source read does not carry the abort flag"
    );
    let plain_insert = queries
        .get("plain_insert")
        .expect("plain_insert alias exists");
    assert!(
        !plain_insert.abort_on_skip,
        "unguarded insert does not carry the abort flag"
    );
    let unguarded_read = queries
        .get("target_read")
        .expect("target_read alias exists");
    assert!(
        !unguarded_read.abort_on_skip,
        "unguarded read does not carry abort_on_skip"
    );
    let unguarded_read_again = queries
        .get("target_read_again")
        .expect("target_read_again alias exists");
    assert!(
        !unguarded_read_again.abort_on_skip,
        "second unguarded read does not carry abort_on_skip"
    );
    for alias in ["target_filter", "target_insert"] {
        let entry = queries
            .get(alias)
            .unwrap_or_else(|| panic!("{alias} alias exists"));
        assert!(
            entry.abort_on_skip,
            "transactional guarded operation {alias} carries abort_on_skip"
        );
    }
}

#[tokio::test]
async fn transaction_response_table_maps_commits_and_aborts_without_reason_leakage() {
    let function = compiled(TX_REFERENCE_PLAN).await;
    let cases = [
        (
            "committed without reason",
            transaction("committed", None, None),
            None,
        ),
        (
            "committed with WAL durability warning",
            transaction("committed", None, Some("wal_durability")),
            None,
        ),
        (
            "skip-aborted reference",
            transaction(
                "aborted",
                Some(QueryValue::Str("skip_aborted".to_string())),
                None,
            ),
            Some(SKIP_MESSAGE),
        ),
        (
            "transaction conflict",
            transaction(
                "aborted",
                Some(QueryValue::Str("tx_conflict".to_string())),
                None,
            ),
            Some(CONFLICT_MESSAGE),
        ),
        (
            "arbitrary secret abort reason",
            transaction(
                "aborted",
                Some(QueryValue::Str(SECRET_REASON.to_string())),
                None,
            ),
            Some(ABORT_MESSAGE),
        ),
        (
            "indeterminate outcome",
            transaction("indeterminate", None, Some("wal_outcome_unknown")),
            Some(INDETERMINATE_MESSAGE),
        ),
    ];

    for (case, info, expected_error) in cases {
        let db = gateway(vec![response_with_transaction(Some(info))]);
        match expected_error {
            None => assert_eq!(
                call_with(&function, db)
                    .await
                    .unwrap_or_else(|error| panic!("{case} must continue: {error}")),
                QueryValue::Int(1),
                "{case} continues to the procedure result"
            ),
            Some(message) => {
                let error = call_with(&function, db)
                    .await
                    .expect_err("non-committed transaction must fail the guest call");
                assert_kind_two(&error, message);
                if case == "arbitrary secret abort reason" {
                    assert!(
                        !error.to_string().contains(SECRET_REASON),
                        "transaction reason must never appear in guest-visible errors"
                    );
                }
            }
        }
    }
}

#[tokio::test]
async fn malformed_transaction_and_invalid_reason_shapes_are_kind_three() {
    let function = compiled(TX_REFERENCE_PLAN).await;
    let malformed = [
        ("missing transaction", raw_response_with_transaction(None)),
        (
            "non-map transaction",
            raw_response_with_transaction(Some(QueryValue::Int(7))),
        ),
        (
            "missing status",
            raw_response_with_transaction(Some(QueryValue::Map(new_map()))),
        ),
        (
            "non-string status",
            raw_response_with_transaction(Some({
                let mut fields = new_map();
                fields.insert("status".to_string(), QueryValue::Bool(true));
                QueryValue::Map(fields)
            })),
        ),
        (
            "unknown status",
            raw_response_with_transaction(Some(transaction("pending", None, None))),
        ),
        (
            "aborted reason missing",
            raw_response_with_transaction(Some(transaction("aborted", None, None))),
        ),
        (
            "aborted reason non-string",
            raw_response_with_transaction(Some(transaction(
                "aborted",
                Some(QueryValue::Int(9)),
                None,
            ))),
        ),
        (
            "committed present non-string reason",
            raw_response_with_transaction(Some(transaction(
                "committed",
                Some(QueryValue::Int(9)),
                None,
            ))),
        ),
        (
            "indeterminate present non-string reason",
            raw_response_with_transaction(Some(transaction(
                "indeterminate",
                Some(QueryValue::Int(9)),
                Some("wal_outcome_unknown"),
            ))),
        ),
    ];

    for (case, response) in malformed {
        let error = call_with(&function, gateway(vec![response]))
            .await
            .unwrap_err();
        assert_kind_three(&error);
        assert!(
            !error.to_string().contains(SECRET_REASON),
            "malformed transaction fixture {case} does not expose reason data"
        );
    }
}

#[tokio::test]
async fn nontransactional_execute_in_tx_using_module_accepts_missing_transaction() {
    let source = r#"@entry procedure p() -> i64 {
    let tx_plan = batch_read(batch_tx(), "tx_read", "people", null);
    let tx_response = db_execute(request(tx_plan));
    let ordinary = batch_read(batch(), "plain_read", "people", null);
    let ordinary_response = db_execute(request(ordinary));
    return 1;
}"#;
    let function = compiled(source).await;
    let db = gateway(vec![
        response_with_transaction(Some(transaction("committed", None, None))),
        response_with_transaction(None),
    ]);
    assert_eq!(
        call_with(&function, Arc::clone(&db))
            .await
            .expect("non-transactional call accepts response without transaction metadata"),
        QueryValue::Int(1)
    );

    let requests = db.requests.lock().expect("requests lock");
    assert_eq!(requests.len(), 2);
    let mut native_tx = Batch::new();
    native_tx.transactional();
    native_tx.query("tx_read", Query::from("people"));
    let mut native_plain = Batch::new();
    native_plain.query("plain_read", Query::from("people"));
    let expected_tx = rmp_serde::to_vec_named(&native_tx.build())
        .expect("native tx request encodes as named DTO");
    let expected_plain = rmp_serde::to_vec_named(&native_plain.build())
        .expect("native ordinary request encodes as named DTO");
    assert_eq!(
        requests[0], expected_tx,
        "transactional request bytes match"
    );
    assert_eq!(requests[1], expected_plain, "ordinary request bytes match");
    let gateway_request_tx: BatchRequest =
        rmp_serde::from_slice(&requests[0]).expect("named tx BatchRequest decodes");
    let gateway_request_plain: BatchRequest =
        rmp_serde::from_slice(&requests[1]).expect("named ordinary BatchRequest decodes");
    assert_eq!(gateway_request_tx, native_tx.build());
    assert_eq!(gateway_request_plain, native_plain.build());
}
