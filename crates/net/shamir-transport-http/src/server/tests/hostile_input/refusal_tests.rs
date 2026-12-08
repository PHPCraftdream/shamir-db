//! Refusal cases driven through the real pre-auth stack — Hyper HTTP/1
//! plus the production `service::handle` body cap/budget accounting
//! (`src/server/service.rs:186-244`). Every refusal must leave the shared
//! `BodyBudget` at its baseline and must not advance state: the request
//! service executor must never run (zero execute calls).

use super::support::{case_failure, drive_with_budget, RequestModel, StackOutcome};

/// Builds a POST `/shamir/v1/request` model with a msgpack content type.
fn request_model(body: &[u8]) -> RequestModel {
    RequestModel::fixed("POST", "/shamir/v1/request", body)
}

fn assert_refusal(outcome: &StackOutcome, want: &str, case: &str, input: &[u8]) {
    assert_eq!(
        outcome.harness_timeout.as_deref(),
        None,
        "{}",
        case_failure(
            case,
            None,
            input,
            &format!(
                "harness timed out in {:?}; a timeout is a test failure",
                outcome.harness_timeout
            )
        )
    );
    assert!(
        outcome.status_line.contains(want),
        "{}",
        case_failure(
            case,
            None,
            input,
            &format!("expected {want} in {:?}", outcome.status_line)
        )
    );
    assert_eq!(
        outcome.budget_in_use,
        0,
        "{}",
        case_failure(
            case,
            None,
            input,
            "budget must return to baseline after the refusal"
        )
    );
    assert_eq!(
        outcome.execute_calls,
        0,
        "{}",
        case_failure(
            case,
            None,
            input,
            "the request service must not run on a refusal"
        )
    );
}

/// Accepted control: a well-formed request within cap and budget is served
/// exactly once and the budget returns to baseline afterwards.
#[tokio::test]
async fn accepted_request_runs_once_and_releases_the_budget() {
    let wire = request_model(b"hello").encode();
    let outcome = drive_with_budget(&wire, 64, 64).await;
    assert_eq!(
        outcome.harness_timeout.as_deref(),
        None,
        "{}",
        case_failure(
            "accepted-control",
            None,
            &wire,
            "harness timeout is a test failure"
        )
    );
    assert!(
        outcome.status_line.contains("200"),
        "{}",
        case_failure(
            "accepted-control",
            None,
            &wire,
            &format!("control must be served, got {:?}", outcome.status_line)
        )
    );
    assert_eq!(
        outcome.execute_calls,
        1,
        "{}",
        case_failure(
            "accepted-control",
            None,
            &wire,
            "executor must run exactly once"
        )
    );
    assert_eq!(
        outcome.budget_in_use,
        0,
        "{}",
        case_failure(
            "accepted-control",
            None,
            &wire,
            "budget must return to baseline after a served request"
        )
    );
}

/// Declared Content-Length above the body cap must be refused 413 before
/// any body byte is admitted.
#[tokio::test]
async fn declared_length_over_body_cap_is_refused_413_with_clean_budget() {
    let wire = request_model(b"hello").encode();
    let outcome = drive_with_budget(&wire, 4, 64).await;
    assert_refusal(&outcome, "413", "length-over-body-cap", &wire);
}

/// Declared length within the body cap but above the shared budget cap must
/// be refused 503 without reserving anything.
#[tokio::test]
async fn declared_length_over_shared_budget_is_refused_503_with_clean_budget() {
    let wire = request_model(b"hello").encode();
    let outcome = drive_with_budget(&wire, 1024, 4).await;
    assert_refusal(&outcome, "503", "length-over-shared-budget", &wire);
}

/// A chunked body whose grown reservation exceeds the shared budget must be
/// refused mid-stream with 503 and release every reserved byte.
#[tokio::test]
async fn chunked_body_over_shared_budget_is_refused_503_with_clean_budget() {
    let model = RequestModel::chunked("POST", "/shamir/v1/request", &[b"aaaa", b"bbbb"], &[]);
    let wire = model.encode();
    let outcome = drive_with_budget(&wire, 1024, 6).await;
    assert_refusal(&outcome, "503", "chunked-over-shared-budget", &wire);
}

/// A chunked body within every cap is served and leaves the budget clean.
#[tokio::test]
async fn chunked_body_within_caps_is_served_and_releases_the_budget() {
    let model = RequestModel::chunked("POST", "/shamir/v1/request", &[b"aa", b"bb"], &[]);
    let wire = model.encode();
    let outcome = drive_with_budget(&wire, 64, 64).await;
    assert_eq!(
        outcome.harness_timeout.as_deref(),
        None,
        "{}",
        case_failure(
            "chunked-within-caps",
            None,
            &wire,
            "harness timeout is a test failure"
        )
    );
    assert!(
        outcome.status_line.contains("200"),
        "{}",
        case_failure(
            "chunked-within-caps",
            None,
            &wire,
            &format!(
                "in-cap chunked body must be served, got {:?}",
                outcome.status_line
            )
        )
    );
    assert_eq!(
        outcome.execute_calls,
        1,
        "{}",
        case_failure(
            "chunked-within-caps",
            None,
            &wire,
            "executor must run exactly once"
        )
    );
    assert_eq!(
        outcome.budget_in_use,
        0,
        "{}",
        case_failure(
            "chunked-within-caps",
            None,
            &wire,
            "budget must return to baseline after a served request"
        )
    );
}

/// A streamed body overshooting the per-request body cap is refused 413 and
/// the partially grown reservation is fully released.
#[tokio::test]
async fn streamed_body_over_body_cap_is_refused_413_with_clean_budget() {
    let model = RequestModel::chunked("POST", "/shamir/v1/request", &[b"aaaa", b"bbbb"], &[]);
    let wire = model.encode();
    let outcome = drive_with_budget(&wire, 6, 1024).await;
    assert_refusal(&outcome, "413", "streamed-over-body-cap", &wire);
}
