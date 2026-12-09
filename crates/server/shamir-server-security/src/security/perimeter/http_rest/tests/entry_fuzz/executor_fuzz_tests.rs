//! REST-executor hostile-input properties: every mutated body ends in the
//! typed `invalid_request` / `BadRequest` refusal with the native handler
//! never run, while the unmutated seed executes exactly once and decodes
//! back to the canonical producer request (`executor.rs` `RestHandler`).

use std::sync::mpsc::SyncSender;
use std::time::Duration;

use super::prng::Xorshift;
use super::support::{
    execute, execute_bounded, execute_request, fixture, hex_head, inflate_declared_map_count,
    locate_map_header, mint_rest_token, nested_execute_request, recording_executor, same_status,
    shutdown_gate, spliced_nested_execute_request, verified_grant,
};
use shamir_query_types::filter::MAX_FILTER_DEPTH;
use shamir_query_types::wire::preflight::raw_cursor::MAX_RAW_WIRE_DEPTH;
use shamir_query_types::wire::DbResponse;
use shamir_transport_http::ExecStatus;

/// `ExecStatus` has no `PartialEq`; asserts two statuses are the same
/// variant, naming the case and truncated hex input.
fn assert_status(outcome: &ExecStatus, expected: ExecStatus, case: &str, body: &[u8]) {
    assert!(
        same_status(*outcome, expected),
        "case {case}: expected {expected:?}, got {outcome:?}; hex {}",
        hex_head(body)
    );
}

/// Asserts the executor body decodes to a typed `invalid_request` error.
fn assert_invalid_request_code(outcome: &super::support::ExecuteOutcome, case: &str, body: &[u8]) {
    match &outcome.response {
        Some(DbResponse::Error { code, .. }) => {
            assert_eq!(
                code,
                "invalid_request",
                "case {case}: refusal code; hex {}",
                hex_head(body)
            );
        }
        _ => panic!(
            "case {case}: refusal body must decode to an error response; hex {}",
            hex_head(body)
        ),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn accepted_seed_control_executes_once_and_decodes_canonically() {
    let f = fixture().await;
    let token = mint_rest_token(&f, "entry-seed").await;
    let grant = verified_grant(&f, &token).await;
    let recording = recording_executor(&f);
    let seed = execute_request();
    let outcome = execute(&recording.handler, &grant, "seed_control", seed.clone()).await;
    assert_status(&outcome.status, ExecStatus::Ok, "seed_control", &seed);
    assert_eq!(recording.calls(), 1, "seed control handler calls");
    // The seed itself is the canonical encoding of the real producer
    // request, so what the native handler observed must re-encode to it.
    assert_eq!(
        recording.last_request_canonical(),
        seed,
        "native handler must observe the canonical seed request"
    );
    shutdown_gate(&f).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn empty_and_every_proper_prefix_is_typed_refusal_without_execution() {
    let f = fixture().await;
    let token = mint_rest_token(&f, "entry-prefix").await;
    let grant = verified_grant(&f, &token).await;
    let recording = recording_executor(&f);
    let seed = execute_request();
    let mut bodies: Vec<(String, Vec<u8>)> = vec![(String::from("empty"), Vec::new())];
    for len in 1..seed.len() {
        bodies.push((format!("prefix_{len}"), seed[..len].to_vec()));
    }
    for (case, body) in bodies {
        let outcome = execute(&recording.handler, &grant, &case, body.clone()).await;
        assert_status(&outcome.status, ExecStatus::BadRequest, &case, &body);
        assert_invalid_request_code(&outcome, &case, &body);
    }
    assert_eq!(
        recording.calls(),
        0,
        "no mutated prefix may reach the native handler"
    );
    // Valid control on the SAME fixture and executor after the refusals.
    let control = execute(&recording.handler, &grant, "control_after_prefixes", seed).await;
    assert_status(
        &control.status,
        ExecStatus::Ok,
        "control_after_prefixes",
        &[],
    );
    assert_eq!(recording.calls(), 1, "control must execute after refusals");
    shutdown_gate(&f).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn replaced_seed_bytes_refuse_typed_or_decode_differently() {
    let f = fixture().await;
    let token = mint_rest_token(&f, "entry-replace").await;
    let grant = verified_grant(&f, &token).await;
    let recording = recording_executor(&f);
    let seed = execute_request();
    const REPLACEMENTS: [u8; 4] = [0x00, 0xff, 0x7f, 0x80];
    let mut accepted = 0usize;
    for byte in REPLACEMENTS {
        for offset in 0..seed.len() {
            if seed[offset] == byte {
                continue; // no-op flip: the seed byte already matches
            }
            let mut body = seed.clone();
            body[offset] = byte;
            let case = format!("replace_{byte:02x}_{offset}");
            let outcome = execute(&recording.handler, &grant, &case, body.clone()).await;
            // Checksum-free format: the oracle is a typed refusal OR a
            // documented successful decode whose canonical re-encoding
            // demonstrably differs from the seed. A decode equal to the
            // seed after a real byte change would mean the byte was
            // ignored and is a defect of this oracle, not a pass.
            if same_status(outcome.status, ExecStatus::Ok) {
                let canonical = recording.last_request_canonical();
                assert_ne!(
                    canonical,
                    seed,
                    "case {case}: accepted mutation must decode to a value that \
                     differs from the canonical seed; hex {}",
                    hex_head(&canonical)
                );
                accepted += 1;
            } else {
                assert_status(&outcome.status, ExecStatus::BadRequest, &case, &body);
                assert_invalid_request_code(&outcome, &case, &body);
            }
        }
    }
    assert_eq!(
        recording.calls(),
        accepted as u64,
        "handler calls must match accepted mutations"
    );
    // Valid control on the SAME fixture and executor after every case.
    let control = execute(
        &recording.handler,
        &grant,
        "control_after_replacements",
        seed,
    )
    .await;
    assert_status(
        &control.status,
        ExecStatus::Ok,
        "control_after_replacements",
        &[],
    );
    assert_eq!(
        recording.calls(),
        accepted as u64 + 1,
        "control must execute after every replacement case"
    );
    shutdown_gate(&f).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn random_bodies_refuse_typed_without_execution() {
    let f = fixture().await;
    let token = mint_rest_token(&f, "entry-random").await;
    let grant = verified_grant(&f, &token).await;
    let recording = recording_executor(&f);
    let mut prng = Xorshift::new(0x2188_beef_cafe_u64);
    for index in 0..12 {
        let len = 1 + prng.below(96);
        let body: Vec<u8> = (0..len).map(|_| (prng.next_u64() & 0xff) as u8).collect();
        let case = format!("random_{index}");
        let outcome = execute(&recording.handler, &grant, &case, body.clone()).await;
        assert_status(&outcome.status, ExecStatus::BadRequest, &case, &body);
        assert_invalid_request_code(&outcome, &case, &body);
    }
    assert_eq!(recording.calls(), 0, "random bodies must not execute");
    // Valid control on the SAME fixture and executor after the refusals.
    let seed = execute_request();
    let control = execute(
        &recording.handler,
        &grant,
        "control_after_random",
        seed.clone(),
    )
    .await;
    assert_status(&control.status, ExecStatus::Ok, "control_after_random", &[]);
    assert_eq!(
        recording.calls(),
        1,
        "control must execute after random refusals"
    );
    assert_eq!(
        recording.last_request_canonical(),
        seed,
        "control must decode canonically after random refusals"
    );
    shutdown_gate(&f).await;
}

/// A body consisting of a full producer-encoded `DbRequest` followed by a
/// second full producer-encoded `DbRequest` must end in the typed
/// `BadRequest` / `invalid_request` refusal with the native handler never
/// run. The executor's response path cannot distinguish "trailing bytes
/// ignored" from "trailing bytes validated" in general, so the assertion
/// covers status, code, the native-handler call count, and the canonical
/// observed request rather than any private decoder state; the valid
/// control on the same fixture and executor keeps executing normally
/// afterwards.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn appended_trailing_request_after_valid_body_is_refused_as_bad_request() {
    let f = fixture().await;
    let token = mint_rest_token(&f, "entry-trailing").await;
    let grant = verified_grant(&f, &token).await;
    let recording = recording_executor(&f);
    // Trailing bytes: a full second producer-encoded request appended after
    // the seed — typed producer output, never hand-typed bytes.
    let mut body = execute_request();
    body.extend_from_slice(&execute_request());
    let outcome = execute(&recording.handler, &grant, "red_trailing", body.clone()).await;
    assert_status(
        &outcome.status,
        ExecStatus::BadRequest,
        "red_trailing",
        &body,
    );
    assert_invalid_request_code(&outcome, "red_trailing", &body);
    assert_eq!(
        recording.calls(),
        0,
        "case red_trailing: trailing bytes ignored by the decoder; hex {}",
        hex_head(&body)
    );
    // Valid control on the SAME fixture and executor after the refusal.
    let seed = execute_request();
    let control = execute(
        &recording.handler,
        &grant,
        "control_after_trailing",
        seed.clone(),
    )
    .await;
    assert_status(
        &control.status,
        ExecStatus::Ok,
        "control_after_trailing",
        &[],
    );
    assert_eq!(
        recording.calls(),
        1,
        "control must execute after the trailing refusal"
    );
    assert_eq!(
        recording.last_request_canonical(),
        seed,
        "control must decode canonically after the trailing refusal"
    );
    shutdown_gate(&f).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn inflated_declared_map_counts_refuse_typed_without_execution() {
    let f = fixture().await;
    let token = mint_rest_token(&f, "entry-counts").await;
    let grant = verified_grant(&f, &token).await;
    let recording = recording_executor(&f);
    let seed = execute_request();
    // Control assertions on the producer bytes: the located headers hold
    // the REAL entry counts the encoder wrote (externally tagged enum
    // variant map = 1 entry; one batch alias = 1 entry) — offsets are
    // derived from the encoder, never hand-computed.
    let top = locate_map_header(&seed, &[]);
    assert_eq!(
        top.map(|(_, _, count)| count),
        Some(4),
        "control: top-level map must hold the tagged enum's four fields"
    );
    let queries = locate_map_header(&seed, &["batch", "queries"]);
    assert_eq!(
        queries.map(|(_, _, count)| count),
        Some(1),
        "control: queries map must hold the one producer alias"
    );
    let mut cases: Vec<(String, Vec<u8>)> = Vec::new();
    // One above what the buffer holds, and the maximum the field allows.
    let top_path: &[&str] = &[];
    let queries_path: &[&str] = &["batch", "queries"];
    for (name, path, above) in [("top", top_path, 5usize), ("queries", queries_path, 2usize)] {
        cases.push((
            format!("inflate_{name}_plus_one"),
            inflate_declared_map_count(&seed, path, above),
        ));
        cases.push((
            format!("inflate_{name}_u32_max"),
            inflate_declared_map_count(&seed, path, u32::MAX as usize),
        ));
    }
    let before = recording.calls();
    for (case, body) in cases {
        let outcome = execute(&recording.handler, &grant, &case, body.clone()).await;
        assert_status(&outcome.status, ExecStatus::BadRequest, &case, &body);
        assert_invalid_request_code(&outcome, &case, &body);
        assert_eq!(
            recording.calls(),
            before,
            "case {case}: inflated declared count must never reach the native handler"
        );
    }
    // Valid control on the SAME fixture and executor after the refusals.
    let control = execute(&recording.handler, &grant, "control_after_counts", seed).await;
    assert_status(&control.status, ExecStatus::Ok, "control_after_counts", &[]);
    assert_eq!(
        recording.calls(),
        before + 1,
        "control must execute after count refusals"
    );
    shutdown_gate(&f).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn deep_nesting_beyond_documented_bound_decodes_at_the_entrance() {
    let f = fixture().await;
    let token = mint_rest_token(&f, "entry-nesting").await;
    let grant = verified_grant(&f, &token).await;
    let recording = recording_executor(&f);
    // Documented behavior: the REST entrance now refuses container
    // nesting past the scanner's encoded-depth bound
    // (`msgpack_extent::DEFAULT_MAX_DEPTH`) BEFORE the recursive alias
    // preflight and typed decode, but admits everything under it;
    // MAX_FILTER_DEPTH (64, shamir-query-types filter_enum.rs) plus the
    // request envelope's wrapper levels sits far below the bound, so this
    // request nested one past the documented filter bound is
    // typed-admitted here. MAX_FILTER_DEPTH itself is still enforced
    // DOWNSTREAM by the engine's batch validation. The nesting is real
    // (one array marker per level, a single leaf), the body stays small,
    // and the decode recursion is bounded by the wire size.
    let deep = nested_execute_request(MAX_FILTER_DEPTH + 1);
    let before = recording.calls();
    let outcome = execute(&recording.handler, &grant, "deep_nesting", deep.clone()).await;
    assert_status(&outcome.status, ExecStatus::Ok, "deep_nesting", &deep);
    assert_eq!(
        recording.calls(),
        before + 1,
        "case deep_nesting: nested request must reach the native handler exactly once"
    );
    // Valid control on the SAME fixture and executor: the shallow seed
    // still executes exactly once and decodes canonically.
    let seed = execute_request();
    let control = execute(
        &recording.handler,
        &grant,
        "control_after_nesting",
        seed.clone(),
    )
    .await;
    assert_status(
        &control.status,
        ExecStatus::Ok,
        "control_after_nesting",
        &[],
    );
    assert_eq!(
        recording.calls(),
        before + 2,
        "control must execute after the deep case"
    );
    assert_eq!(
        recording.last_request_canonical(),
        seed,
        "control must decode canonically after the deep case"
    );
    shutdown_gate(&f).await;
}

/// Nesting depth staged at the REST entrance for the depth-10,000 case.
const DEEP_DEPTH: usize = 10_000;
/// Worker stack for the depth-10,000 case: the deep request bytes are
/// spliced iteratively from a producer-encoded depth-1 request, so no
/// deep Rust value is built, cloned, serialized or dropped; 64 MiB
/// bounds the shallow encode plus any gate-admitted decode recursion.
const WORKER_STACK_BYTES: usize = 64 * 1024 * 1024;
/// Watchdog bound for the whole worker run, applied twice: as an in-runtime
/// `tokio::time::timeout` around `execute` and as the outer `recv_timeout`.
const WORKER_BOUND: Duration = Duration::from_secs(20);

/// Everything the outer synchronous test needs to run its assertions
/// without touching fixture types that are not `Send` across the join.
struct DeepWorkerReport {
    deep_body: Vec<u8>,
    deep: super::support::ExecuteOutcome,
    deep_calls_delta: u64,
    control: super::support::ExecuteOutcome,
    control_calls_delta: u64,
    control_canonical: Vec<u8>,
}

/// Worker body: builds the depth-10,000 body, then the real fixture, token,
/// grant and recording executor INSIDE a current-thread Tokio runtime on
/// this thread, and runs the actual `RestHandler::execute` under a 20 s
/// `tokio::time::timeout` built inside `block_on` (never outside). The
/// shallow seed control uses the SAME fixture and executor. The result is
/// reported over a sync channel; on any panic the channel drops and the
/// outer test fails instead of hanging.
fn run_deep_nesting_worker(report_tx: SyncSender<DeepWorkerReport>) {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("case deep_nesting_10k: worker current-thread runtime");
    runtime.block_on(async move {
        let f = fixture().await;
        let token = mint_rest_token(&f, "entry-nesting-10k").await;
        let grant = verified_grant(&f, &token).await;
        let recording = recording_executor(&f);
        let deep = spliced_nested_execute_request(DEEP_DEPTH);
        let before = recording.calls();
        let deep_outcome = execute_bounded(
            &recording.handler,
            &grant,
            "deep_nesting_10k",
            deep.clone(),
            WORKER_BOUND,
        )
        .await;
        let deep_calls_delta = recording.calls() - before;
        let seed = execute_request();
        let control = execute(
            &recording.handler,
            &grant,
            "control_after_nesting_10k",
            seed,
        )
        .await;
        let control_calls_delta = recording.calls() - before - deep_calls_delta;
        let control_canonical = recording.last_request_canonical();
        shutdown_gate(&f).await;
        let _ = report_tx.send(DeepWorkerReport {
            deep_body: deep,
            deep: deep_outcome,
            deep_calls_delta,
            control,
            control_calls_delta,
            control_canonical,
        });
    });
}

/// Depth 10,000 nesting must TERMINATE at the actual REST entrance with
/// the production typed refusal.
///
/// Stage precision: the entrance (`executor.rs`) runs the iterative
/// depth-capped extent scanner BEFORE `validate_request_alias_caps` and
/// `rmp_serde::from_slice`, so a body nested past
/// `msgpack_extent::DEFAULT_MAX_DEPTH` is deterministically refused
/// typed without ANY recursive traversal — the recursion never starts.
/// The oracle therefore ASSERTS the production outcome: typed
/// `BadRequest` + `invalid_request` refusal with the native handler
/// never run (an `Ok` ending is impossible at this depth and would mean
/// the entrance gate regressed).
///
/// The worker runs on a dedicated 64 MiB thread (the deep request bytes
/// are spliced iteratively, so only the shallow encode plus the
/// gate-refused decode remain) and the whole run is bounded twice
/// (in-runtime 20 s `tokio::time::timeout`, outer `recv_timeout(20s)`).
/// CAVEAT: a `std::thread` cannot be forcibly cancelled — if the CPU
/// loop outlives the bound this test fails but the worker thread keeps
/// running until process exit.
#[test]
fn deep_nesting_depth_10k_terminates_on_big_stack_worker() {
    let (report_tx, report_rx) = std::sync::mpsc::sync_channel::<DeepWorkerReport>(1);
    let worker = std::thread::Builder::new()
        .name(String::from("rest-deep-nesting-worker"))
        .stack_size(WORKER_STACK_BYTES)
        .spawn(move || run_deep_nesting_worker(report_tx))
        .expect("case deep_nesting_10k: spawn budget-sized worker thread");
    let report = match report_rx.recv_timeout(WORKER_BOUND) {
        Ok(report) => report,
        Err(_) => panic!(
            "case deep_nesting_10k: worker did not report within 20s; CAVEAT: the sync \
             decode is a CPU loop that cannot be preempted, so the worker thread \
             cannot be forcibly cancelled on this timeout"
        ),
    };
    worker
        .join()
        .expect("case deep_nesting_10k: worker thread panicked");
    // Production outcome, asserted directly: the entrance depth gate
    // refuses the depth-10,000 body typed BEFORE any recursive stage.
    assert_status(
        &report.deep.status,
        ExecStatus::BadRequest,
        "deep_nesting_10k",
        &report.deep_body,
    );
    assert_invalid_request_code(&report.deep, "deep_nesting_10k", &report.deep_body);
    assert_eq!(
        report.deep_calls_delta,
        0,
        "case deep_nesting_10k: refused deep request must never reach the native \
         handler; hex {}",
        hex_head(&report.deep_body)
    );
    // Valid control on the SAME fixture and executor: the shallow seed
    // still executes exactly once and decodes canonically.
    assert_status(
        &report.control.status,
        ExecStatus::Ok,
        "control_after_nesting_10k",
        &[],
    );
    assert_eq!(
        report.control_calls_delta, 1,
        "control must execute exactly once after the depth-10k case"
    );
    assert_eq!(
        report.control_canonical,
        execute_request(),
        "control must decode canonically after the depth-10k case"
    );
}

/// Scanner-derived boundary fixtures (#2203 part b): the wrapper overhead
/// around the spliced filter arrays is MEASURED with
/// `msgpack_extent::max_container_depth` on the depth-1 producer fixture
/// (never hardcoded), then the at-cap fixture is asserted to measure
/// EXACTLY `DEFAULT_MAX_DEPTH` and the cap+1 fixture one past it.
fn cap_boundary_fixtures() -> (Vec<u8>, Vec<u8>) {
    // The probe is deep enough that the spliced branch is the deepest one
    // (a shallow probe is dominated by the default projection branch and
    // would overstate the overhead by one).
    const PROBE_LEVELS: usize = 16;
    let probe = spliced_nested_execute_request(PROBE_LEVELS);
    let overhead = shamir_connect::common::msgpack_extent::max_container_depth(&probe)
        .expect("producer probe fixture must scan")
        - PROBE_LEVELS; // the spliced filter arrays are PROBE_LEVELS of the levels
    let at_cap = spliced_nested_execute_request(
        shamir_connect::common::msgpack_extent::DEFAULT_MAX_DEPTH - overhead,
    );
    assert_eq!(
        shamir_connect::common::msgpack_extent::max_container_depth(&at_cap),
        Some(shamir_connect::common::msgpack_extent::DEFAULT_MAX_DEPTH),
        "at-cap fixture must measure EXACTLY the protocol depth"
    );
    let above_cap = spliced_nested_execute_request(
        shamir_connect::common::msgpack_extent::DEFAULT_MAX_DEPTH - overhead + 1,
    );
    assert_eq!(
        shamir_connect::common::msgpack_extent::max_container_depth(&above_cap),
        Some(shamir_connect::common::msgpack_extent::DEFAULT_MAX_DEPTH + 1),
        "cap+1 fixture must measure EXACTLY one past the protocol depth"
    );
    (at_cap, above_cap)
}

/// Boundary fixtures for the shared decoder's iterative raw walk: depth
/// exactly [`MAX_RAW_WIRE_DEPTH`] (accepted) and one past it (refused by the
/// walk, BELOW the connect-level `DEFAULT_MAX_DEPTH` gate).
fn raw_cap_boundary_fixtures() -> (Vec<u8>, Vec<u8>) {
    const PROBE_LEVELS: usize = 16;
    let probe = spliced_nested_execute_request(PROBE_LEVELS);
    let overhead = shamir_connect::common::msgpack_extent::max_container_depth(&probe)
        .expect("producer probe fixture must scan")
        - PROBE_LEVELS;
    let at_cap = spliced_nested_execute_request(MAX_RAW_WIRE_DEPTH - overhead);
    assert_eq!(
        shamir_connect::common::msgpack_extent::max_container_depth(&at_cap),
        Some(MAX_RAW_WIRE_DEPTH),
        "raw at-cap fixture must measure EXACTLY the raw-walk depth"
    );
    let above_cap = spliced_nested_execute_request(MAX_RAW_WIRE_DEPTH - overhead + 1);
    assert_eq!(
        shamir_connect::common::msgpack_extent::max_container_depth(&above_cap),
        Some(MAX_RAW_WIRE_DEPTH + 1),
        "raw cap+1 fixture must measure EXACTLY one past the raw-walk depth"
    );
    (at_cap, above_cap)
}

/// At-cap bytes must NOT be refused by the EARLY depth gate: if the
/// entrance refuses them at all it must be a LATER typed reason, never
/// the gate's distinctive `depth limit` message.
fn assert_not_depth_gate(outcome: &super::support::ExecuteOutcome, case: &str, body: &[u8]) {
    if let Some(DbResponse::Error { message, .. }) = &outcome.response {
        assert!(
            !message.contains("depth limit"),
            "case {case}: at-cap legal bytes must not be gate-refused, got `{message}`; hex {}",
            hex_head(body)
        );
    }
}

/// Cap+1 refusal must carry the gate's DISTINCTIVE message text: same
/// code/status as the generic invalid_request refusal, different message.
fn assert_depth_gate_refusal(outcome: &super::support::ExecuteOutcome, case: &str, body: &[u8]) {
    match &outcome.response {
        Some(DbResponse::Error { code, message }) => {
            assert_eq!(
                code,
                "invalid_request",
                "case {case}: gate refusal code; hex {}",
                hex_head(body)
            );
            assert!(
                message.contains("depth limit"),
                "case {case}: refusal must be the EARLY depth gate, got `{message}`; hex {}",
                hex_head(body)
            );
        }
        _ => panic!(
            "case {case}: refusal body must decode to an error response; hex {}",
            hex_head(body)
        ),
    }
}

/// At-cap boundary at the REAL REST entrance: a producer-encoded request
/// whose spliced filter arrays put the total wire depth exactly at
/// `MAX_RAW_WIRE_DEPTH` (the shared decoder's iterative raw walk, the
/// effective request cap below the connect-level `DEFAULT_MAX_DEPTH`) must
/// traverse the iterative gate WITHOUT a stack overflow on a thread matching the nominal production
/// Tokio worker stack. EXACT verdict: these are valid legal producer
/// bytes, so the seed's acceptance path applies — `ExecStatus::Ok` with
/// the native handler run EXACTLY once; never a `depth limit` gate
/// refusal; any panic or watchdog expiry is a test failure.
///
/// The 20 s external watchdog cannot preempt a CPU-only loop; a std
/// thread cannot be forcibly cancelled after an expiry (disclosed).
#[test]
fn request_at_encoded_depth_cap_traverses_gate_on_nominal_stack() {
    let (done, worker_finished) = std::sync::mpsc::channel::<()>();
    let handle = std::thread::Builder::new()
        // Matches the nominal production Tokio worker stack (2 MiB): the
        // at-cap decode must be survivable where production runs it.
        .stack_size(2 * 1024 * 1024)
        .spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("case runtime")
                    .block_on(async {
                        let f = fixture().await;
                        let token = mint_rest_token(&f, "entry-at-cap").await;
                        let grant = verified_grant(&f, &token).await;
                        let recording = recording_executor(&f);
                        let (at_cap, _above_cap) = raw_cap_boundary_fixtures();
                        let outcome =
                            execute(&recording.handler, &grant, "depth_cap_at", at_cap.clone())
                                .await;
                        let calls = recording.calls();
                        // At cap the legal bytes PASS the depth gate and the
                        // whole entrance: EXACT verdict Ok + one handler call.
                        assert_not_depth_gate(&outcome, "depth_cap_at", &at_cap);
                        assert_status(&outcome.status, ExecStatus::Ok, "depth_cap_at", &at_cap);
                        assert_eq!(
                            calls, 1,
                            "case depth_cap_at: accepted at-cap request must reach the \
                             native handler exactly once"
                        );
                        // Valid control on the SAME fixture and executor.
                        let seed = execute_request();
                        let control =
                            execute(&recording.handler, &grant, "control_after_at_cap", seed).await;
                        assert_status(&control.status, ExecStatus::Ok, "control_after_at_cap", &[]);
                        shutdown_gate(&f).await;
                    })
            }));
            if let Err(inner) = result {
                let message = inner
                    .downcast_ref::<String>()
                    .cloned()
                    .or_else(|| inner.downcast_ref::<&str>().map(|s| s.to_string()))
                    .unwrap_or_else(|| String::from("non-string at-cap worker panic"));
                panic!("at-cap worker panicked: {message}");
            }
            done.send(())
                .expect("at-cap worker: completion handoff to the watchdog failed");
        })
        .expect("spawn at-cap worker");
    match worker_finished.recv_timeout(WORKER_BOUND) {
        Ok(()) => {}
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => panic!(
            "case depth_cap_at: worker exceeded the {WORKER_BOUND:?} external watchdog \
             deadline; the worker thread cannot be forcibly cancelled and continues to run"
        ),
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => panic!(
            "case depth_cap_at: worker thread dropped the completion channel without \
             sending (worker panicked before reporting)"
        ),
    }
    handle.join().expect("at-cap worker join");
}

/// Cap+1 boundary at the REAL REST entrance: one more array level puts
/// the total wire depth one past the scanner bound; the iterative gate
/// must refuse typed `BadRequest` / `invalid_request` BEFORE the
/// recursive alias preflight and decode — the bytes are otherwise valid
/// producer output, so zero native-handler calls plus the gate's
/// DISTINCTIVE `depth limit` message (asserted through the response body,
/// same code/status as a generic invalid_request) prove the EARLY
/// scanner refusal before any recursion.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn request_above_encoded_depth_cap_refuses_typed_before_any_recursion() {
    let f = fixture().await;
    let token = mint_rest_token(&f, "entry-depth-cap").await;
    let grant = verified_grant(&f, &token).await;
    let recording = recording_executor(&f);
    let (_at_cap, above_cap) = cap_boundary_fixtures();
    let outcome = execute(
        &recording.handler,
        &grant,
        "depth_cap_above",
        above_cap.clone(),
    )
    .await;
    assert_status(
        &outcome.status,
        ExecStatus::BadRequest,
        "depth_cap_above",
        &above_cap,
    );
    assert_depth_gate_refusal(&outcome, "depth_cap_above", &above_cap);
    assert_eq!(
        recording.calls(),
        0,
        "case depth_cap_above: over-bound nesting must never reach the native handler"
    );
    // Valid control on the SAME fixture and executor.
    let seed = execute_request();
    let control = execute(&recording.handler, &grant, "control_after_depth_cap", seed).await;
    assert_status(
        &control.status,
        ExecStatus::Ok,
        "control_after_depth_cap",
        &[],
    );
    assert_eq!(
        recording.calls(),
        1,
        "control must execute after the refusal"
    );
    shutdown_gate(&f).await;
}

/// Depth one past the shared raw walk but still under the connect-level
/// gate: the request is refused as a typed `invalid_request` by the
/// iterative walk (no recursion started, native handler never run) and the
/// refusal is NOT the early gate's distinctive `depth limit` message.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn request_above_raw_walk_cap_refuses_typed_below_the_protocol_gate() {
    let f = fixture().await;
    let token = mint_rest_token(&f, "entry-raw-cap").await;
    let grant = verified_grant(&f, &token).await;
    let recording = recording_executor(&f);
    let (_at_cap, above_cap) = raw_cap_boundary_fixtures();
    let outcome = execute(
        &recording.handler,
        &grant,
        "raw_cap_above",
        above_cap.clone(),
    )
    .await;
    assert_status(
        &outcome.status,
        ExecStatus::BadRequest,
        "raw_cap_above",
        &above_cap,
    );
    assert_invalid_request_code(&outcome, "raw_cap_above", &above_cap);
    assert_not_depth_gate(&outcome, "raw_cap_above", &above_cap);
    assert_eq!(
        recording.calls(),
        0,
        "case raw_cap_above: over-bound nesting must never reach the native handler"
    );
    shutdown_gate(&f).await;
}
