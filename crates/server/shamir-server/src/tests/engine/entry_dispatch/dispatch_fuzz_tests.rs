//! Native-dispatch hostile-input properties: every mutated request ends
//! in a TYPED handler response — never a panic, hang, or untyped reply —
//! while the unmutated seed reaches the DB layer (`core.rs:556`).
//!
//! INACCESSIBLE COUNTER, disclosed: the decode gate's
//! `decoded_request_count` seam
//! (`engine/db_handler/handler/test_seams.rs:178`) is
//! `pub(in crate::engine::db_handler)` and is reachable only from tests
//! inside that module tree (`engine/db_handler/tests/...`), NOT from this
//! `crate::tests::engine::entry_dispatch` subtree. Production visibility
//! was deliberately NOT widened for these tests, so every assertion here
//! keys on publicly observable handler output (the typed response codes)
//! instead of the counter. Under the fixture (nonexistent database
//! `prod`), the observable mapping is: a body that fails MessagePack
//! decoding must
//! answer only the typed `invalid_request` refusal; a body that decodes
//! to a value whose canonical named re-encoding EQUALS the seed must
//! dispatch exactly like the seed, i.e. `unknown_db`; a body that decodes
//! to a DIFFERENT value is a changed VALID request, which the handler may
//! legitimately refuse with any typed code — for example
//! `unsupported_query_version`
//! (`engine/db_handler/repo_admin/execute.rs:84-99`) or `unknown_db` —
//! or answer with another valid typed response (e.g. a changed op).
//! Acceptance of every differing valid request is NOT asserted: refusal
//! with a typed code is lawful handler behaviour.

use super::support::{
    deep_execute_request, dispatch, execute_request, fixture, hex_head, session, NESTING_DEPTH,
};
use shamir_query_types::wire::{DbRequest, DbResponse};

/// Asserts a typed `invalid_request` refusal, naming the case. The
/// decoded-request counter is NOT asserted: it is private to
/// `crate::engine::db_handler` (see module doc) and no lawful test path
/// exists from this subtree.
fn assert_refused(case: &str, req: &[u8], response: &DbResponse) {
    match response {
        DbResponse::Error { code, .. } => {
            assert_eq!(
                code,
                "invalid_request",
                "case {case}: refusal code; hex {}",
                hex_head(req)
            );
        }
        other => panic!(
            "case {case}: expected typed invalid_request refusal, got {other:?}; hex {}",
            hex_head(req)
        ),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn accepted_seed_control_reaches_db_layer() {
    let (handler, session) = fixture().await;
    let seed = execute_request();
    let response = dispatch(&handler, &session, "seed_control", &seed).await;
    // `unknown_db` is the observable proof the decode gate accepted and
    // the DB-name lookup refused (counter inaccessible; see module doc).
    assert!(
        matches!(&response, DbResponse::Error { code, .. } if code == "unknown_db"),
        "case seed_control: must reach the DB layer (unknown_db), got {response:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn empty_every_prefix_and_every_replacement_refuse_typed() {
    let (handler, _session) = fixture().await;
    let seed = execute_request();
    let canonical_seed = seed.clone();
    let mut cases: Vec<(String, Vec<u8>)> = vec![(String::from("empty"), Vec::new())];
    for len in 1..seed.len() {
        cases.push((format!("prefix_{len}"), seed[..len].to_vec()));
    }
    const REPLACEMENTS: [u8; 4] = [0x00, 0xff, 0x7f, 0x80];
    for byte in REPLACEMENTS {
        for (offset, slot) in seed.iter().enumerate() {
            if *slot == byte {
                continue; // no-op flip: the seed byte already matches
            }
            let mut body = seed.clone();
            body[offset] = byte;
            cases.push((format!("replace_{byte:02x}_{offset}"), body));
        }
    }

    for (case, body) in &cases {
        // The mutation oracle: parse the producer seed replacement first.
        // A MessagePack decode failure must be refused typed
        // (`invalid_request`). A successful decode is classified by its
        // canonical `rmp_serde` named re-encoding: EQUAL to the seed means
        // the body is the same request and must dispatch exactly like the
        // seed (`unknown_db` under the fixture, since `prod` is missing);
        // DIFFERENT means a changed VALID request, which may lawfully be
        // refused with any typed code (e.g. `unsupported_query_version`,
        // `engine/db_handler/repo_admin/execute.rs:84-99`, or `unknown_db`)
        // or answered with another valid typed response (e.g. a changed
        // op) — both accepted without further assertion. A panic, a hang,
        // or an untyped reply cannot reach this loop at all: `dispatch`
        // (`support.rs`) is bounded by a watchdog (a timeout panics the
        // test) and decodes every reply as `DbResponse`.
        enum DecodeClass {
            Undecodable,
            SeedEquivalent,
            Changed,
        }
        let class = match rmp_serde::from_slice::<DbRequest>(body) {
            Err(_) => DecodeClass::Undecodable,
            Ok(decoded) => {
                let canonical =
                    rmp_serde::to_vec_named(&decoded).expect("canonical re-encode of decoded seed");
                if canonical == canonical_seed {
                    DecodeClass::SeedEquivalent
                } else {
                    DecodeClass::Changed
                }
            }
        };
        let response = dispatch(&handler, &session(), case, body).await;
        match (&class, &response) {
            (DecodeClass::Undecodable, DbResponse::Error { code, .. }) => {
                assert_eq!(
                    code,
                    "invalid_request",
                    "case {case}: undecodable mutation must be refused typed; hex {}",
                    hex_head(body)
                );
            }
            (DecodeClass::Undecodable, other) => panic!(
                "case {case}: undecodable mutation must answer the typed invalid_request \
                 refusal, got {other:?}; hex {}",
                hex_head(body)
            ),
            (DecodeClass::SeedEquivalent, DbResponse::Error { code, .. }) => {
                assert_eq!(
                    code,
                    "unknown_db",
                    "case {case}: seed-equivalent decode must dispatch exactly like the \
                     seed (unknown_db under the fixture), got `{code}`; hex {}",
                    hex_head(body)
                );
            }
            (DecodeClass::SeedEquivalent, other) => panic!(
                "case {case}: seed-equivalent decode must dispatch exactly like the seed \
                 (unknown_db under the fixture), got {other:?}; hex {}",
                hex_head(body)
            ),
            // Changed valid request: any typed response is lawful — a
            // typed refusal (`unsupported_query_version`, `unknown_db`,
            // ...) or another valid typed result. Nothing to assert.
            (DecodeClass::Changed, _) => {}
        }
    }
    // Valid control on the SAME handler instance after every refusal.
    let control = dispatch(&handler, &session(), "control_after_refusals", &seed).await;
    assert!(
        matches!(&control, DbResponse::Error { code, .. } if code == "unknown_db"),
        "case control_after_refusals: control must reach the DB layer, got {control:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn random_bodies_refuse_typed() {
    let (handler, _session) = fixture().await;
    let mut state: u64 = 0x2188_badc0de_u64;
    for index in 0..12 {
        let len = 1 + (state % 128) as usize;
        let body: Vec<u8> = (0..len)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                (state & 0xff) as u8
            })
            .collect();
        let case = format!("random_{index}");
        let response = dispatch(&handler, &session(), &case, &body).await;
        assert_refused(&case, &body, &response);
    }
    // Valid control on the SAME handler instance after the random refusals.
    let seed = execute_request();
    let control = dispatch(&handler, &session(), "control_after_random", &seed).await;
    assert!(
        matches!(&control, DbResponse::Error { code, .. } if code == "unknown_db"),
        "case control_after_random: control must reach the DB layer, got {control:?}"
    );
}

/// RED ORACLE (suspected production defect, kept red on purpose)
///
/// Suspected defect: the native decode path
/// (`engine/db_handler/handler/core.rs:564`) runs
/// `rmp_serde::from_slice::<DbRequest>(req)` with NO full-consumption
/// check, so a full second producer-encoded request appended after the
/// declared request is silently ignored by the decoder. The typed outcome
/// for the appended request is expected to be the `invalid_request`
/// decode refusal; the assertion diagnostics carry the single-request
/// baseline code, so a failure of equality shows the baseline code the
/// ignored trailing request provably did NOT change.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn red_trailing_bytes_are_ignored() {
    let (handler, _session) = fixture().await;
    let seed = execute_request();
    // Canonical single-request baseline on the SAME handler; its typed
    // code is carried into every diagnostic below.
    let baseline = dispatch(&handler, &session(), "trailing_baseline", &seed).await;
    let baseline_code = match &baseline {
        DbResponse::Error { code, .. } => code.clone(),
        other => panic!(
            "case trailing_baseline: expected a typed error response, got {other:?}; hex {}",
            hex_head(&seed)
        ),
    };
    // Trailing bytes: a full second producer-encoded request appended
    // after the seed — typed producer output, never hand-typed bytes.
    let mut trailing = seed.clone();
    trailing.extend_from_slice(&execute_request());
    let response = dispatch(&handler, &session(), "trailing_bytes", &trailing).await;
    // The appended producer request must be refused as a decode failure
    // (`invalid_request`), NOT silently ignored. The diagnostic reports
    // the observed code and the single-request baseline code so the
    // equality (or its absence) demonstrates whether the appended request
    // influenced the answer at all.
    match &response {
        DbResponse::Error { code, .. } => {
            assert_eq!(
                code,
                "invalid_request",
                "RED ORACLE trailing_bytes: an appended producer-encoded request must be \
                 refused with invalid_request, but the decoder returned `{code}` while the \
                 unmodified single request answered `{baseline_code}` — the equality delta \
                 demonstrates the appended request was {} by the decoder \
                 (core.rs:564 has no full-consumption check); hex {}",
                if *code == baseline_code {
                    "ignored"
                } else {
                    "not ignored"
                },
                hex_head(&trailing)
            );
        }
        other => panic!(
            "RED ORACLE trailing_bytes: expected the typed invalid_request refusal for the \
             appended producer request, got {other:?}; single-request baseline code \
             `{baseline_code}`; hex {}",
            hex_head(&trailing)
        ),
    }
}

/// The typed path DOES carry deep nesting: a producer-built
/// `DbRequest::Execute` whose WHERE filter nests `FilterValue::Array`
/// `NESTING_DEPTH` deep is visited level by level by `FilterValue`'s
/// `visit_seq` decoder (`read/filter_value_decoder.rs:73`, no decode-time
/// depth cap; the depth bound `MAX_FILTER_DEPTH` is enforced AFTER decode,
/// inside the engine's `validate_executable_guards`).
///
/// Source-determined outcome classes: the handler decodes the request
/// first and the DB-layer name lookup (`db_execute.rs:148`) runs BEFORE
/// the engine's filter/value depth guard (line 169). With the fixture's
/// nonexistent database `prod`, an ACCEPTED typed deep request returns
/// `unknown_db`; a decode refusal returns `invalid_request`. Because the
/// decoded-request counter is inaccessible from this subtree (see module
/// doc), acceptance vs refusal is keyed on these codes alone: a deep
/// request answering `unknown_db` is by source construction a decoded
/// request. The depth guard itself is unreachable through this fixture
/// and is NOT asserted here.
///
/// Watchdog: the case runs on a dedicated 32 MiB stack thread (BOTH the
/// msgpack encoder, building/serializing `deep_execute_request`, and the
/// msgpack decoder recurse per level) and thread completion is awaited
/// through an EXTERNAL bounded channel: the spawner blocks in
/// `recv_timeout(DEEP_BOUND)`; an expiry is a typed test failure. Caveat,
/// disclosed: a Rust thread cannot be forcibly cancelled, so a hung
/// worker keeps running after the watchdog fires — the bound detects the
/// hang, it cannot reclaim the CPU.
#[test]
fn deep_nested_where_value_decodes_within_stack_budget() {
    const DEEP_BOUND: std::time::Duration = std::time::Duration::from_secs(20);
    let (done, worker_finished) = std::sync::mpsc::channel::<()>();
    let handle = std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(move || {
            // Built and serialized INSIDE the 32 MiB thread: encoding
            // recurses per level just like decoding and needs the same
            // large stack. This synchronous encoding step cannot be
            // preempted by any async watchdog, which is why it runs here.
            let wire = deep_execute_request(NESTING_DEPTH);
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("test runtime")
                    .block_on(async {
                        let (handler, _session) = fixture().await;
                        // Control: the shallow producer request decodes on
                        // the SAME handler and reaches the DB layer
                        // deterministically.
                        let shallow_wire = deep_execute_request(1);
                        let shallow =
                            dispatch(&handler, &session(), "shallow_control", &shallow_wire).await;
                        assert!(
                            matches!(
                                &shallow,
                                DbResponse::Error { code, .. } if code == "unknown_db"
                            ),
                            "case shallow_control: must decode and reach the DB layer \
                             (unknown_db), got {shallow:?}; hex {}",
                            hex_head(&shallow_wire)
                        );
                        // Deep case on the SAME handler: an accepted typed
                        // decode is refused by the DB-name lookup
                        // (`unknown_db`) before any engine guard; a decode
                        // refusal is `invalid_request` (refusal-delta
                        // class). Either way it must be one of these two
                        // typed codes — never an arbitrary error.
                        let deep = dispatch(&handler, &session(), "nesting_bomb", &wire).await;
                        match &deep {
                            DbResponse::Error { code, .. } if code == "unknown_db" => {}
                            DbResponse::Error { code, .. } if code == "invalid_request" => {}
                            DbResponse::Error { code, .. } => panic!(
                                "case nesting_bomb: decoded deep request must be refused by \
                                 the DB-name lookup (unknown_db) or refused at the decode \
                                 gate (invalid_request), got `{code}`; hex {}",
                                hex_head(&wire)
                            ),
                            other => panic!(
                                "case nesting_bomb: must answer a typed error response, \
                                 got {other:?}; hex {}",
                                hex_head(&wire)
                            ),
                        }
                    })
            }));
            // Surface any inner panic with case + hex diagnostics intact,
            // then unblock the external watchdog either way.
            if let Err(inner) = result {
                let message = inner
                    .downcast_ref::<String>()
                    .cloned()
                    .or_else(|| inner.downcast_ref::<&str>().map(|s| s.to_string()))
                    .unwrap_or_else(|| String::from("non-string nesting worker panic"));
                panic!("nesting worker panicked: {message}");
            }
            done.send(())
                .expect("nesting worker: completion handoff to the external watchdog failed");
        })
        .expect("spawn nesting worker");
    // External bounded watchdog: the spawner waits on the channel, not on
    // the JoinHandle. An expiry is a typed test failure. Caveat: the
    // worker thread cannot be cancelled and keeps running to completion.
    match worker_finished.recv_timeout(DEEP_BOUND) {
        Ok(()) => {}
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => panic!(
            "case nesting_bomb: nesting worker exceeded the {DEEP_BOUND:?} external \
             watchdog deadline; the 32 MiB worker thread cannot be forcibly cancelled \
             and continues to run"
        ),
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => panic!(
            "case nesting_bomb: nesting worker thread dropped the completion channel \
             without sending (worker panicked before reporting)"
        ),
    }
    handle.join().expect("nesting worker join");
}
