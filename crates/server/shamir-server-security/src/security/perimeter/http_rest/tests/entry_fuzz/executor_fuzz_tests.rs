//! REST-executor hostile-input properties: every mutated body ends in the
//! typed `invalid_request` / `BadRequest` refusal with the native handler
//! never run, while the unmutated seed executes exactly once and decodes
//! back to the canonical producer request (`executor.rs` `RestHandler`).

use super::prng::Xorshift;
use super::support::{
    execute, execute_request, fixture, hex_head, inflate_declared_map_count, locate_map_header,
    mint_rest_token, nested_execute_request, recording_executor, same_status, shutdown_gate,
    verified_grant,
};
use shamir_query_types::filter::MAX_FILTER_DEPTH;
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

/// RED ORACLE (suspected production defect, kept red on purpose)
///
/// Source-confirmed defect context: the REST executor decode path
/// (`http_rest/executor.rs:235`) runs `rmp_serde::from_slice::<DbRequest>`
/// with NO full-consumption check, so trailing bytes after the first
/// complete MessagePack object are silently ignored by the decoder.
///
/// Expected (asserted) behavior: a body consisting of a full
/// producer-encoded `DbRequest` followed by a second full
/// producer-encoded `DbRequest` must end in the typed `BadRequest` /
/// `invalid_request` refusal with the native handler never run.
///
/// Observed (suspected) behavior: the executor decodes only the FIRST
/// request, ignores the appended producer-encoded request, and runs the
/// native handler exactly once — the same outcome as the canonical seed
/// alone — so the `BadRequest` assertions below are expected to fail.
///
/// Limitation, stated precisely: the executor's response path cannot
/// distinguish "trailing bytes ignored" from "trailing bytes validated",
/// because a refusal of the WHOLE body and a decode of only the FIRST
/// request followed by successful execution are observably different
/// here (BadRequest vs Ok), but "ignored trailing bytes" vs "some other
/// lenient parse" is not; the native-handler call count and the canonical
/// observed request are the only public evidence available, which is why
/// the oracle asserts on status, code, call count, and the canonical
/// request rather than on any private decoder state.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn red_trailing_bytes_after_valid_request_are_not_silently_ignored() {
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
    // Documented behavior, kept green on purpose: the REST entrance decodes
    // without a nesting limit (`executor.rs:238`); MAX_FILTER_DEPTH (64,
    // shamir-query-types filter_enum.rs) is enforced DOWNSTREAM by the
    // engine's batch validation, not by this entrance, so a request nested
    // one past the documented bound is typed-admitted here. The nesting is
    // real (one array marker per level, a single leaf), the body stays
    // small, and the decode recursion is bounded by the wire size.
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
