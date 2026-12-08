//! Authorization-entrance hostile-input properties: the canonical parsed
//! `Authorization` value an anonymous client sends must reach the gate
//! byte-exact (edge OWS is stripped by the transport, never by the gate) or
//! the request must be refused at a typed stage without execution
//! (`src/server/service.rs:419`, `src/gate.rs:9`).

use super::support;
use super::support::Xorshift;

/// One mutated `Authorization` value; `prefix` mutations truncate the seed.
struct Mutation {
    name: String,
    value: Vec<u8>,
}

fn mutations(seed: &[u8]) -> Vec<Mutation> {
    const REPLACEMENTS: [u8; 6] = [0x00, 0x20, 0x7f, 0x80, 0x09, 0x3a];
    let mut out = Vec::new();
    out.push(Mutation {
        name: String::from("empty_value"),
        value: Vec::new(),
    });
    for len in 1..seed.len() {
        out.push(Mutation {
            name: format!("prefix_{len}"),
            value: seed[..len].to_vec(),
        });
    }
    for byte in REPLACEMENTS {
        for (offset, slot) in seed.iter().enumerate() {
            if *slot == byte {
                continue; // no-op flip: the seed byte already matches
            }
            let mut value = seed.to_vec();
            value[offset] = byte;
            out.push(Mutation {
                name: format!("replace_{byte:02x}_{offset}"),
                value,
            });
        }
    }
    out
}

/// Leading and trailing OWS (`SP`/`HTAB`) are not part of an HTTP field
/// value: the transport strips them before the header reaches the gate (the
/// scanner's own `trim_ows`, `src/framing/scanner.rs:179-187`, mirrors the
/// same rule Hyper applies when it fills the header map). The gate oracle is
/// therefore the *parsed* canonical value, not the impossible raw wire
/// bytes; interior OWS is preserved and stays part of the identity.
fn expected_parsed_value(value: &[u8]) -> Vec<u8> {
    let mut out = value;
    while matches!(out.first(), Some(b' ' | b'\t')) {
        out = &out[1..];
    }
    while matches!(out.last(), Some(b' ' | b'\t')) {
        out = &out[..out.len() - 1];
    }
    out.to_vec()
}

/// Asserts the only possible outcomes for one mutated request: a typed
/// 400 refusal at the head, or passthrough of the canonical parsed value
/// into the gate with a documented Ok and exactly one execution. A gate
/// observation that differs from the parsed header value is a finding
/// (raw edge-OWS bytes never reach the gate: the transport strips them).
async fn assert_passthrough_or_refusal(case: &str, wire: &[u8], sent_value: &[u8]) {
    let expected = expected_parsed_value(sent_value);
    let outcome = support::drive(wire).await;
    outcome.ensure_live(case, wire);
    match &outcome.seen {
        None => {
            assert_eq!(
                outcome.status,
                Some(400),
                "{}",
                support::head_refusal_message(case, wire, outcome.status)
            );
            assert_eq!(
                outcome.execute_calls,
                0,
                "{}",
                support::case_message(case, wire, "executor ran on a refused head")
            );
        }
        Some(seen) => {
            assert!(
                !seen.multiple,
                "{}",
                support::case_message(case, wire, "gate saw Multiple for a single header")
            );
            assert_eq!(
                seen.value.as_deref(),
                Some(expected.as_slice()),
                "{}",
                support::case_message(
                    case,
                    wire,
                    "gate observed bytes differ from the parsed canonical header value"
                )
            );
            assert_eq!(
                outcome.status,
                Some(200),
                "{}",
                support::case_message(case, wire, "single value must be allowed")
            );
            assert_eq!(
                outcome.execute_calls,
                1,
                "{}",
                support::case_message(case, wire, "executor call count")
            );
        }
    }
}

#[tokio::test]
async fn accepted_seed_control_reaches_gate_unchanged() {
    let seed = support::seed_header_value();
    let wire = support::authorization_request(&seed);
    assert!(
        wire.windows(seed.len()).any(|w| w == seed),
        "fixture encoder must place the raw seed value into the header region"
    );
    let outcome = support::drive(&wire).await;
    outcome.ensure_live("seed_control", &wire);
    support::assert_status(&outcome, 200, "seed_control", &wire);
    let seen = outcome.seen.as_ref().expect("gate ran for control");
    assert!(!seen.multiple);
    assert_eq!(seen.value.as_deref(), Some(seed.as_slice()));
    assert_eq!(outcome.execute_calls, 1);
}

#[tokio::test]
async fn hostile_value_bytes_reach_gate_unchanged_or_are_refused_at_head() {
    let seed = support::seed_header_value();
    for mutation in mutations(&seed) {
        let wire = support::authorization_request(&mutation.value);
        assert_passthrough_or_refusal(&mutation.name, &wire, &mutation.value).await;
    }
}

#[tokio::test]
async fn random_printable_values_reach_gate_unchanged() {
    let mut prng = Xorshift::new(0x2188_dead_beef_u64);
    for index in 0..24 {
        let len = 1 + prng.below(48);
        let value: Vec<u8> = (0..len).map(|_| 0x21 + (prng.below(0x5e) as u8)).collect();
        let wire = support::authorization_request(&value);
        let case = format!("random_{index}");
        assert_passthrough_or_refusal(&case, &wire, &value).await;
    }
}

#[tokio::test]
async fn multiple_authorization_headers_are_typed_unauthorized_without_execution() {
    let seed = support::seed_header_value();
    let wire = support::two_authorization_request(&seed, &seed);
    let outcome = support::drive(&wire).await;
    outcome.ensure_live("multiple_headers", &wire);
    support::assert_status(&outcome, 401, "multiple_headers", &wire);
    let seen = outcome.seen.as_ref().expect("gate ran for multiple");
    assert!(seen.multiple, "gate must classify two headers as Multiple");
    assert_eq!(seen.value, None);
    assert_eq!(outcome.execute_calls, 0);
}

#[tokio::test]
async fn missing_authorization_is_typed_unauthorized_without_execution() {
    let wire = support::request_without_authorization();
    let outcome = support::drive(&wire).await;
    outcome.ensure_live("missing_header", &wire);
    support::assert_status(&outcome, 401, "missing_header", &wire);
    let seen = outcome.seen.as_ref().expect("gate ran for missing");
    assert!(!seen.multiple);
    assert_eq!(seen.value, None);
    assert_eq!(outcome.execute_calls, 0);
}

/// A typed 401 refusal and the valid control run on the SAME context and
/// gate instance: the refusal must not poison the shared state, and the
/// control must still reach the executor exactly once.
#[tokio::test]
async fn refusal_then_valid_control_on_same_instance() {
    let harness = support::start().await;
    let seed = support::seed_header_value();
    let refused = support::two_authorization_request(&seed, &seed);
    let outcome = harness.drive(&refused).await;
    outcome.ensure_live("same_instance_refusal", &refused);
    support::assert_status(&outcome, 401, "same_instance_refusal", &refused);
    assert_eq!(
        outcome.execute_calls,
        0,
        "{}",
        support::case_message(
            "same_instance_refusal",
            &refused,
            "refused request must not execute"
        )
    );
    let seed = support::seed_header_value();
    let seed_wire = support::authorization_request(&seed);
    let control = harness.drive(&seed_wire).await;
    control.ensure_live("same_instance_control", &seed_wire);
    support::assert_status(&control, 200, "same_instance_control", &seed_wire);
    let seen = harness
        .gate()
        .take_seen()
        .expect("gate must run for the control");
    assert!(!seen.multiple);
    assert_eq!(seen.value.as_deref(), Some(seed.as_slice()));
    assert_eq!(
        control.execute_calls,
        1,
        "{}",
        support::case_message(
            "same_instance_control",
            &seed_wire,
            "valid control must execute exactly once"
        )
    );
    harness.shutdown().await;
}

/// Row 53: the legs run against the actual public production listener entry
/// `serve` (`src/server/accept.rs:55-82`, delegating to `serve_inner`), not
/// a rebuilt stack. A counting admission observes every granted permit; the
/// refused connection (typed 401, zero executions) must release its permit
/// before the valid control leg on the SAME listener/server instance, and
/// the control must still execute exactly once.
#[tokio::test]
async fn production_listener_admission_releases_permits_after_refusal() {
    let harness = support::start().await;
    let seed = support::seed_header_value();
    let valid_wire = support::authorization_request(&seed);
    let refused_wire = support::two_authorization_request(&seed, &seed);

    // Valid leg: one permit granted and fully released.
    let outcome = harness.drive(&valid_wire).await;
    outcome.ensure_live("listener_valid_leg", &valid_wire);
    support::assert_status(&outcome, 200, "listener_valid_leg", &valid_wire);
    assert_eq!(
        outcome.execute_calls,
        1,
        "{}",
        support::case_message("listener_valid_leg", &valid_wire, "executor call count")
    );
    let seen = outcome
        .seen
        .as_ref()
        .expect("gate ran for listener valid leg");
    assert!(!seen.multiple);
    assert_eq!(seen.value.as_deref(), Some(seed.as_slice()));
    harness
        .await_permits_released("listener_valid_leg", &valid_wire)
        .await;
    assert_eq!(harness.admission().admitted(), 1);
    assert_eq!(harness.admission().live(), 0);

    // Refused leg: admitted, then released despite the typed 401 refusal.
    let outcome = harness.drive(&refused_wire).await;
    outcome.ensure_live("listener_refused_leg", &refused_wire);
    support::assert_status(&outcome, 401, "listener_refused_leg", &refused_wire);
    assert_eq!(
        outcome.execute_calls,
        0,
        "{}",
        support::case_message(
            "listener_refused_leg",
            &refused_wire,
            "refused request must not execute"
        )
    );
    harness
        .await_permits_released("listener_refused_leg", &refused_wire)
        .await;
    assert_eq!(harness.admission().admitted(), 2);
    assert_eq!(harness.admission().live(), 0);

    // Control leg on the SAME listener/server instance: admission still
    // admits and the executor still runs exactly once.
    let outcome = harness.drive(&valid_wire).await;
    outcome.ensure_live("listener_control_leg", &valid_wire);
    support::assert_status(&outcome, 200, "listener_control_leg", &valid_wire);
    assert_eq!(outcome.execute_calls, 1);
    let seen = harness
        .gate()
        .take_seen()
        .expect("gate must run for the listener control leg");
    assert!(!seen.multiple);
    assert_eq!(seen.value.as_deref(), Some(seed.as_slice()));
    harness
        .await_permits_released("listener_control_leg", &valid_wire)
        .await;
    assert_eq!(harness.admission().admitted(), 3);
    assert_eq!(harness.admission().live(), 0);
    harness.shutdown().await;
}
