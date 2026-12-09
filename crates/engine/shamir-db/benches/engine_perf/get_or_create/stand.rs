use std::collections::BTreeMap;
use std::hint::black_box;
use std::sync::{Arc, Mutex, OnceLock};

use bench_scale_tool::Harness;
use shamir_db::engine::repo::{BoxRepoFactory, RepoConfig};
use shamir_db::engine::table::TableConfig;
use shamir_db::ShamirDb;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl;
use shamir_query_builder::query::Query;
use shamir_query_builder::write;
use shamir_query_types::batch::{BatchError, BatchRequest, BatchResponse};
use shamir_query_types::read::QueryRecord;
use shamir_query_types::write::InsertedRecord;
use shamir_types::types::value::QueryValue;

const DB: &str = "bench";
const REPO: &str = "main";
const TABLE: &str = "users";
const CLIENTS: &[usize] = &[1, 4, 16, 64];
const MAX_RETRIES: usize = 3;
const REPORT_COUNT: usize = 7 * 3 * CLIENTS.len();

pub const REPORT_HEADER: &str = "method | scenario | clients | rows_per_name | ids_returned | ids_agree | errors | error_codes | committed_versions | wal_bytes | storage_writes";

type Attempt = Result<BatchResponse, BatchError>;
type ReportStore = Arc<Mutex<Vec<Option<Report>>>>;

static REPORTS: OnceLock<ReportStore> = OnceLock::new();

#[derive(Clone, Copy)]
enum Scenario {
    OneNew,
    Existing,
    OwnNew,
}

impl Scenario {
    fn name(self) -> &'static str {
        match self {
            Self::OneNew => "one_new_name",
            Self::Existing => "existing_names",
            Self::OwnNew => "own_new_names",
        }
    }

    fn key(self, client: usize) -> String {
        match self {
            Self::OneNew => "shared-new".to_string(),
            Self::Existing => format!("existing-{client}"),
            Self::OwnNew => format!("own-new-{client}"),
        }
    }
}

#[derive(Clone, Copy)]
enum Strategy {
    SelectInsert,
    InsertCatch,
    UpsertSame,
    UpsertValue,
    ConflictSelect,
    ExplicitTx,
    Retry,
}

impl Strategy {
    fn name(self) -> &'static str {
        match self {
            Self::SelectInsert => "select_then_insert",
            Self::InsertCatch => "insert_catch_unique_then_select",
            Self::UpsertSame => "upsert_same_value",
            Self::UpsertValue => "upsert_with_value",
            Self::ConflictSelect => "insert_on_conflict_select",
            Self::ExplicitTx => "transaction_select_insert",
            Self::Retry => "select_insert_bounded_retry",
        }
    }

    fn index(self) -> usize {
        match self {
            Self::SelectInsert => 0,
            Self::InsertCatch => 1,
            Self::UpsertSame => 2,
            Self::UpsertValue => 3,
            Self::ConflictSelect => 4,
            Self::ExplicitTx => 5,
            Self::Retry => 6,
        }
    }
}

struct Fixture {
    db: Arc<ShamirDb>,
    _directory: tempfile::TempDir,
}

struct Metrics {
    committed_versions: u64,
    wal_bytes: Option<u64>,
}

struct Report {
    method: &'static str,
    scenario: &'static str,
    clients: usize,
    rows_per_name: String,
    ids_returned: usize,
    ids_agree: bool,
    errors: usize,
    error_codes: String,
    committed_versions: u64,
    wal_bytes: Option<u64>,
    storage_writes: Option<u64>,
}

fn report_store() -> &'static ReportStore {
    REPORTS.get_or_init(|| {
        Arc::new(Mutex::new(
            std::iter::repeat_with(|| None)
                .take(REPORT_COUNT)
                .collect::<Vec<Option<Report>>>(),
        ))
    })
}

fn report_index(strategy: Strategy, scenario: Scenario, clients: usize) -> usize {
    let scenario_index = match scenario {
        Scenario::OneNew => 0,
        Scenario::Existing => 1,
        Scenario::OwnNew => 2,
    };
    let client_index = CLIENTS
        .iter()
        .position(|registered| *registered == clients)
        .expect("registered client count");
    (strategy.index() * 3 + scenario_index) * CLIENTS.len() + client_index
}

fn record(name: &str, payload: &str) -> QueryValue {
    write::doc()
        .set("name", name)
        .expect("name field")
        .set("payload", payload)
        .expect("payload field")
        .build()
}

fn select_by_name(name: &str) -> BatchRequest {
    let mut batch = Batch::new();
    batch
        .id("select")
        .query("select", Query::from(TABLE).where_eq("name", name));
    batch.build()
}

fn insert_name(name: &str, payload: &str, select_on_conflict: bool) -> BatchRequest {
    let mut insert = write::insert(TABLE).row(record(name, payload));
    if select_on_conflict {
        insert = insert.on_conflict_select(["name"]);
    }
    let mut batch = Batch::new();
    batch.id("insert").insert("insert", insert);
    batch.build()
}

fn upsert_name(name: &str, payload: Option<&str>) -> BatchRequest {
    let key = write::doc().set("name", name).expect("upsert key");
    let value = match payload {
        Some(payload) => record(name, payload),
        None => write::doc()
            .set("name", name)
            .expect("same name value")
            .build(),
    };
    let operation = write::upsert(TABLE)
        .key(key)
        .value(value)
        .build()
        .expect("build upsert");
    let mut batch = Batch::new();
    batch.id("upsert").upsert("upsert", operation);
    batch.build()
}

async fn execute(db: &ShamirDb, request: &BatchRequest) -> Attempt {
    db.execute(DB, request).await
}

async fn selected(db: &ShamirDb, name: &str) -> Result<BatchResponse, BatchError> {
    execute(db, &select_by_name(name)).await
}

fn records<'a>(response: &'a BatchResponse, alias: &str) -> &'a [QueryRecord] {
    response
        .results
        .get(alias)
        .map_or(&[], |result| result.records.as_slice())
}

fn record_id(record: &QueryRecord) -> Option<String> {
    match record {
        QueryRecord::Inserted(InsertedRecord { id: Some(id), .. }) => Some(id.to_string()),
        _ => record.get_value_str("_id").map(str::to_owned),
    }
}

fn returned_id(response: &BatchResponse) -> Option<String> {
    response
        .results
        .values()
        .flat_map(|result| result.records.iter())
        .find_map(record_id)
}

/// Strategy 1: select with `Query::where_eq`, then `write::insert` if absent.
async fn select_then_insert(db: &ShamirDb, name: &str, payload: &str) -> Attempt {
    let existing = selected(db, name).await?;
    if !records(&existing, "select").is_empty() {
        return Ok(existing);
    }
    execute(db, &insert_name(name, payload, false)).await
}

/// Strategy 2: insert; on `unique_violation`, read with `Query::where_eq`.
async fn insert_catch_unique_then_select(db: &ShamirDb, name: &str, payload: &str) -> Attempt {
    match execute(db, &insert_name(name, payload, false)).await {
        Ok(response) => Ok(response),
        Err(error) if error.code() == Some("unique_violation") => selected(db, name).await,
        Err(error) => Err(error),
    }
}

/// Strategy 3: upsert keyed by name with the same name and `seed` payload value.
async fn upsert_same_value(db: &ShamirDb, name: &str) -> Attempt {
    execute(db, &upsert_name(name, Some("seed"))).await
}

/// Strategy 4: upsert keyed by name with the name and payload value.
async fn upsert_with_value(db: &ShamirDb, name: &str, payload: &str) -> Attempt {
    execute(db, &upsert_name(name, Some(payload))).await
}

/// Strategy 5: insert using landed `Insert::on_conflict_select(["name"])`.
async fn insert_on_conflict_select(db: &ShamirDb, name: &str, payload: &str) -> Attempt {
    execute(db, &insert_name(name, payload, true)).await
}

/// Strategy 6: interactive transaction query, conditional insert, and commit.
async fn transaction_select_insert(db: &ShamirDb, name: &str, payload: &str) -> Attempt {
    let (mut tx, _snapshot, _tx_repo) = db.tx_begin(DB, REPO, "snapshot").await?;
    let existing = db.tx_execute(DB, &select_by_name(name), &mut tx).await?;
    if !records(&existing, "select").is_empty() {
        let _ = db.tx_commit(DB, REPO, tx).await?;
        return Ok(existing);
    }
    let inserted = db
        .tx_execute(DB, &insert_name(name, payload, false), &mut tx)
        .await?;
    let outcome = db.tx_commit(DB, REPO, tx).await?;
    if outcome.status == "committed" {
        Ok(inserted)
    } else {
        Err(BatchError::QueryError {
            alias: "transaction".to_string(),
            message: outcome
                .reason
                .unwrap_or_else(|| "transaction aborted".to_string()),
            code: outcome.abort_code,
        })
    }
}

/// Strategy 7: select/insert, retrying up to three unique violations.
async fn select_insert_bounded_retry(db: &ShamirDb, name: &str, payload: &str) -> Attempt {
    let mut attempt = 0;
    loop {
        let existing = selected(db, name).await?;
        if !records(&existing, "select").is_empty() {
            return Ok(existing);
        }
        match execute(db, &insert_name(name, payload, false)).await {
            Ok(response) => return Ok(response),
            Err(error) if error.code() == Some("unique_violation") => {
                if attempt == MAX_RETRIES {
                    return selected(db, name).await;
                }
                attempt += 1;
            }
            Err(error) => return Err(error),
        }
    }
}

async fn run_strategy(db: &ShamirDb, strategy: Strategy, name: &str, payload: &str) -> Attempt {
    match strategy {
        Strategy::SelectInsert => select_then_insert(db, name, payload).await,
        Strategy::InsertCatch => insert_catch_unique_then_select(db, name, payload).await,
        Strategy::UpsertSame => upsert_same_value(db, name).await,
        Strategy::UpsertValue => upsert_with_value(db, name, payload).await,
        Strategy::ConflictSelect => insert_on_conflict_select(db, name, payload).await,
        Strategy::ExplicitTx => transaction_select_insert(db, name, payload).await,
        Strategy::Retry => select_insert_bounded_retry(db, name, payload).await,
    }
}

async fn seed_existing(db: &ShamirDb, clients: usize) {
    for client in 0..clients {
        execute(
            db,
            &insert_name(&Scenario::Existing.key(client), "seed", false),
        )
        .await
        .expect("seed existing name");
    }
}

async fn fresh_fixture(scenario: Scenario, clients: usize) -> Fixture {
    let directory = tempfile::TempDir::new().expect("temporary repository directory");
    let db = Arc::new(ShamirDb::init_memory().await.expect("initialize database"));
    db.create_db(DB).await.expect("create database");
    let config = RepoConfig::new(REPO, BoxRepoFactory::fjall(directory.path().join("repo")))
        .add_table(TableConfig::new(TABLE));
    db.add_repo(DB, config).await.expect("create repository");

    let mut index = Batch::new();
    index.id("index").create_index(
        "index",
        ddl::create_index("by_name", TABLE).field("name").unique(),
    );
    execute(&db, &index.build())
        .await
        .expect("create unique name index");
    if matches!(scenario, Scenario::Existing) {
        seed_existing(&db, clients).await;
    }
    Fixture {
        db,
        _directory: directory,
    }
}

async fn invoke_clients(
    db: Arc<ShamirDb>,
    strategy: Strategy,
    scenario: Scenario,
    clients: usize,
) -> Vec<Attempt> {
    let barrier = Arc::new(tokio::sync::Barrier::new(clients));
    let mut tasks = Vec::with_capacity(clients);
    for client in 0..clients {
        let db = Arc::clone(&db);
        let barrier = Arc::clone(&barrier);
        let name = scenario.key(client);
        tasks.push(tokio::spawn(async move {
            barrier.wait().await;
            run_strategy(&db, strategy, &name, &format!("client-{client}")).await
        }));
    }
    let mut results = Vec::with_capacity(clients);
    for task in tasks {
        results.push(task.await.expect("client task"));
    }
    results
}

fn error_codes(results: &[Attempt]) -> (usize, String) {
    let mut counts = BTreeMap::<String, usize>::new();
    for error in results.iter().filter_map(|result| result.as_ref().err()) {
        *counts
            .entry(error.code().unwrap_or("unknown").to_string())
            .or_default() += 1;
    }
    let errors = counts.values().sum();
    let codes = if counts.is_empty() {
        "-".to_string()
    } else {
        counts
            .into_iter()
            .map(|(code, count)| format!("{code}:{count}"))
            .collect::<Vec<_>>()
            .join(",")
    };
    (errors, codes)
}

async fn metric_snapshot(db: &ShamirDb) -> Metrics {
    let db_instance = db.get_db(DB).expect("database");
    let repo = db_instance.get_repo(REPO).expect("repository");
    let committed_versions = repo.tx_metrics().snapshot().txs_committed;
    let wal_bytes = repo
        .wal_group()
        .await
        .ok()
        .filter(|wal| !wal.is_mem_sink())
        .map(|wal| wal.bytes_written_total());
    Metrics {
        committed_versions,
        wal_bytes,
    }
}

fn delta(before: Option<u64>, after: Option<u64>) -> Option<u64> {
    before
        .zip(after)
        .map(|(before, after)| after.saturating_sub(before))
}

async fn run_cell(
    fixture: Fixture,
    strategy: Strategy,
    scenario: Scenario,
    clients: usize,
) -> Report {
    let before = metric_snapshot(&fixture.db).await;
    let results = invoke_clients(Arc::clone(&fixture.db), strategy, scenario, clients).await;

    let mut name_rows = BTreeMap::new();
    let mut actual_ids = BTreeMap::new();
    for client in 0..clients {
        let name = scenario.key(client);
        if name_rows.contains_key(&name) {
            continue;
        }
        let response = selected(&fixture.db, &name)
            .await
            .expect("row-count report query");
        let rows = records(&response, "select");
        name_rows.insert(name.clone(), rows.len());
        actual_ids.insert(name, rows.iter().find_map(record_id));
    }
    let ids = results
        .iter()
        .map(|result| result.as_ref().ok().and_then(returned_id))
        .collect::<Vec<_>>();
    let ids_returned = ids.iter().filter(|id| id.is_some()).count();
    let ids_agree = ids
        .iter()
        .enumerate()
        .all(|(client, returned)| match returned {
            None => true,
            Some(returned) => {
                actual_ids
                    .get(&scenario.key(client))
                    .and_then(Option::as_ref)
                    == Some(returned)
            }
        });
    let rows_per_name = if name_rows.values().all(|rows| *rows == 1) {
        "1".to_string()
    } else {
        name_rows
            .values()
            .map(usize::to_string)
            .collect::<Vec<_>>()
            .join(",")
    };
    let after = metric_snapshot(&fixture.db).await;
    let (errors, codes) = error_codes(&results);
    Report {
        method: strategy.name(),
        scenario: scenario.name(),
        clients,
        rows_per_name,
        ids_returned,
        ids_agree,
        errors,
        error_codes: codes,
        committed_versions: after
            .committed_versions
            .saturating_sub(before.committed_versions),
        wal_bytes: delta(before.wal_bytes, after.wal_bytes),
        storage_writes: None,
    }
}

fn display_metric(value: Option<u64>) -> String {
    value.map_or_else(|| "n/a".to_string(), |value| value.to_string())
}

fn print_report(report: &Report) {
    println!(
        "{} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {}",
        report.method,
        report.scenario,
        report.clients,
        report.rows_per_name,
        report.ids_returned,
        report.ids_agree,
        report.errors,
        report.error_codes,
        display_metric(Some(report.committed_versions)),
        display_metric(report.wal_bytes),
        display_metric(report.storage_writes),
    );
}

pub fn register_cells(harness: &mut Harness) {
    let _ = report_store();
    for strategy in [
        Strategy::SelectInsert,
        Strategy::InsertCatch,
        Strategy::UpsertSame,
        Strategy::UpsertValue,
        Strategy::ConflictSelect,
        Strategy::ExplicitTx,
        Strategy::Retry,
    ] {
        for scenario in [Scenario::OneNew, Scenario::Existing, Scenario::OwnNew] {
            for &clients in CLIENTS {
                let id = format!(
                    "get_or_create/{}/{}/{}",
                    strategy.name(),
                    scenario.name(),
                    clients
                );
                let reports = Arc::clone(report_store());
                let index = report_index(strategy, scenario, clients);
                harness.bench_batched_async(
                    &id,
                    move || async move { fresh_fixture(scenario, clients).await },
                    move |fixture| {
                        let reports = Arc::clone(&reports);
                        async move {
                            let report = run_cell(fixture, strategy, scenario, clients).await;
                            black_box(&report);
                            reports.lock().expect("report mutex poisoned")[index] = Some(report);
                        }
                    },
                );
            }
        }
    }
}

pub fn print_reports() {
    println!("{REPORT_HEADER}");
    for report in report_store()
        .lock()
        .expect("report mutex poisoned")
        .iter()
        .flatten()
    {
        print_report(report);
    }
}
