//! Observability-entrance hostile-input properties: raw untrusted bytes on
//! the wire end in a typed response status or a clean connection close, the
//! listener never panics, and the documented `/healthz` contract keeps
//! working after every refusal (same instance, same listener).
//!
//! DISCLOSED LIMITATION — the `ByteBudget` here is NOT a per-request
//! admission budget. In this service it is consumed only by the response
//! scrape rendering (`observability/mod.rs:708-768`: the metrics handler
//! samples it into the `shamir_response_budget_waiters` gauge); no hostile
//! INPUT reserves bytes from it, and this service has no body-admission
//! path that would. There is therefore no observable per-refusal budget
//! delta to assert, and the per-hostile-input zero-used assertions were
//! removed as vacuous. What IS asserted: the listener spawns with a FINITE
//! budget (cap unchanged) and every exchange stays typed without panic.

use super::prng::Xorshift;
use super::support::{raw_exchange, spawn_server, RawOutcome, FUZZ_BUDGET_CAP};
use crate::byte_budget::ByteBudget;
use crate::observability::ObservabilityHandle;

/// Control writer: this service has NO typed HTTP request serializer (the
/// crate only ever ANSWERS HTTP; it never composes client requests), so the
/// control request uses the crate's own normal HTTP writer shape — the same
/// request-line form the sibling production tests (`handle_tests.rs`) write
/// on the wire: request line, `Host`, `Connection: close`, empty body.
fn healthz_control() -> Vec<u8> {
    b"GET /healthz HTTP/1.1\r\nHost: shamir.test\r\nConnection: close\r\n\r\n".to_vec()
}

/// Fails with case name and truncated hex input.
fn fail(case: &str, input: &[u8], detail: &str) -> String {
    let end = input.len().min(128);
    let mut hex = String::new();
    for byte in &input[..end] {
        hex.push_str(&format!("{byte:02x}"));
    }
    format!("case {case}: {detail}; hex {hex}")
}

/// Asserts the typed outcome classes: a documented response status or a
/// clean close; then asserts the budget stays configured (finite cap) and
/// re-checks the healthz control on the same listener instance. The
/// budget's `used()` count is deliberately NOT asserted here: hostile
/// request bytes never reserve from it (see module doc — it is sampled
/// only by response-scrape gauge rendering).
async fn assert_typed(
    handle: &ObservabilityHandle,
    budget: &ByteBudget,
    case: &str,
    payload: &[u8],
) {
    let outcome = raw_exchange(handle, case, payload).await;
    match outcome {
        RawOutcome::Response(status) => {
            // Only a documented success outcome or a typed refusal status
            // is acceptable; an arbitrary 5xx (e.g. a panic mapped to 500)
            // is a finding, not a pass.
            let documented = (200..=299).contains(&status)
                || matches!(status, 400 | 404 | 405 | 408 | 413 | 414 | 431 | 501);
            assert!(
                documented,
                "{}",
                fail(
                    case,
                    payload,
                    &format!("status {status} is neither a documented success nor a typed refusal")
                )
            );
        }
        RawOutcome::Eof => {}
        RawOutcome::Reset(reason) => panic!(
            "{}",
            fail(
                case,
                payload,
                &format!("connection reset is not a typed refusal: {reason}")
            )
        ),
    }
    // Budget state is response-scrape gauge state, not admission state:
    // only the finite, unchanged cap is observable per hostile input.
    assert_eq!(
        budget.cap(),
        Some(FUZZ_BUDGET_CAP),
        "budget cap must stay configured"
    );
    let control = raw_exchange(handle, "healthz_control_after_refusal", &healthz_control()).await;
    assert_eq!(
        control,
        RawOutcome::Response(200),
        "{}",
        fail(case, payload, "healthz control broke after the refusal")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn accepted_seed_control_returns_200_healthz() {
    let (_dir, handle, budget) = spawn_server().await;
    let outcome = raw_exchange(&handle, "seed_control", &healthz_control()).await;
    assert_eq!(outcome, RawOutcome::Response(200));
    assert_eq!(budget.cap(), Some(FUZZ_BUDGET_CAP));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn empty_connection_is_a_clean_close() {
    let (_dir, handle, _budget) = spawn_server().await;
    let outcome = raw_exchange(&handle, "empty_connection", b"").await;
    assert!(
        matches!(outcome, RawOutcome::Eof | RawOutcome::Response(400)),
        "empty connection must close cleanly or answer 400"
    );
    let control = raw_exchange(&handle, "healthz_control_after_empty", &healthz_control()).await;
    assert_eq!(control, RawOutcome::Response(200));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mutated_healthz_requests_stay_typed() {
    let (_dir, handle, budget) = spawn_server().await;
    let seed = healthz_control();
    const REPLACEMENTS: [u8; 4] = [0x00, 0xff, 0x7f, 0x80];
    let mut cases: Vec<(String, Vec<u8>)> = Vec::new();
    // EVERY single-byte position of the small seed.
    for byte in REPLACEMENTS {
        for (offset, slot) in seed.iter().enumerate() {
            if *slot == byte {
                continue; // no-op flip: the seed byte already matches
            }
            let mut payload = seed.clone();
            payload[offset] = byte;
            cases.push((format!("replace_{byte:02x}_{offset}"), payload));
        }
    }
    // EVERY proper prefix of the seed.
    for len in 1..seed.len() {
        cases.push((format!("prefix_{len}"), seed[..len].to_vec()));
    }
    cases.push((String::from("http09"), b"GET /healthz\r\n\r\n".to_vec()));
    cases.push((
        String::from("unknown_route"),
        b"GET /nope HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n".to_vec(),
    ));
    for (case, payload) in cases {
        assert_typed(&handle, &budget, &case, &payload).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn random_bytes_never_panic_and_stay_typed() {
    let (_dir, handle, budget) = spawn_server().await;
    let mut prng = Xorshift::new(0x2188_5eed_1337_u64);
    for index in 0..8 {
        let len = 16 + prng.below(240);
        let payload: Vec<u8> = (0..len).map(|_| (prng.next_u64() & 0xff) as u8).collect();
        assert_typed(&handle, &budget, &format!("random_{index}"), &payload).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn oversized_request_line_and_header_flood_stay_typed() {
    let (_dir, handle, budget) = spawn_server().await;
    let mut huge = Vec::from(&b"GET /"[..]);
    huge.extend(std::iter::repeat_n(b'a', 64 * 1024));
    huge.extend_from_slice(b" HTTP/1.1\r\nHost: x\r\n\r\n");
    assert_typed(&handle, &budget, "huge_request_line", &huge).await;

    let mut flood = Vec::from(&b"GET /healthz HTTP/1.1\r\nHost: x\r\n"[..]);
    for index in 0..200 {
        flood.extend_from_slice(format!("X-Fuzz-{index}: v\r\n").as_bytes());
    }
    flood.extend_from_slice(b"Connection: close\r\n\r\n");
    assert_typed(&handle, &budget, "header_flood", &flood).await;
}
