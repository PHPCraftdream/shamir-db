//! Login-route body hostile-input properties: every mutated request ends in
//! a typed refusal or a documented Ok whose received body equals the wire
//! framing bytes, and a refused request never reaches `handle`
//! (`src/server/routes/login/route_handler.rs:16`).

use super::support::{
    exchange, exchange_with_hook, hex_head, RecordingRoutes, RequestModel, Xorshift, BEGIN_LIMIT,
};
use crate::server::service::unauthorized_body;
use std::sync::Arc;

const ROUTE: &str = "/shamir/v1/auth/begin";

fn seed_request() -> Vec<u8> {
    RequestModel::fixed("POST", ROUTE, &unauthorized_body()).encode()
}

fn request_with_body(body: &[u8]) -> Vec<u8> {
    RequestModel::fixed("POST", ROUTE, body).encode()
}

/// Declared-length texts the fixture must be tested against, derived from
/// the encoder and the route limit rather than hardcoded wire bytes: one
/// past the route's `body_limit` and the `u32::MAX` ceiling.
fn oversized_declared_lengths() -> Vec<String> {
    vec![format!("{}", BEGIN_LIMIT + 1), format!("{}", u32::MAX)]
}

/// Rewrites the declared Content-Length produced by the fixture encoder,
/// replacing only the digit region located through the encoder.
fn rewrite_declared_length(wire: &[u8], new_text: &str) -> Vec<u8> {
    let needle = b"Content-Length: ";
    let start = wire
        .windows(needle.len())
        .position(|window| window == needle)
        .expect("fixture encoder must emit Content-Length");
    let digits_start = start + needle.len();
    let digits_end = digits_start
        + wire[digits_start..]
            .iter()
            .take_while(|byte| byte.is_ascii_digit())
            .count();
    let mut out = wire.to_vec();
    out.splice(
        digits_start..digits_end,
        new_text.as_bytes().iter().copied(),
    );
    out
}

#[tokio::test]
async fn accepted_seed_control_reaches_handle_byte_exact() {
    let seed = unauthorized_body();
    let wire = seed_request();
    let (hook, status) = exchange("seed_control", &wire).await;
    assert_eq!(
        status,
        Some(200),
        "case seed_control: status; hex {}",
        hex_head(&wire)
    );
    let bodies = hook.handle_bodies();
    assert_eq!(
        bodies,
        vec![seed.to_vec()],
        "case seed_control: handle must receive the exact seed body"
    );
    assert!(
        hook.refusals().is_empty(),
        "case seed_control: seed control must not be refused"
    );
}

#[tokio::test]
async fn empty_body_is_documented_ok_with_empty_handle_body() {
    let wire = request_with_body(b"");
    let (hook, status) = exchange("empty_body", &wire).await;
    assert_eq!(
        status,
        Some(200),
        "case empty_body: status; hex {}",
        hex_head(&wire)
    );
    assert_eq!(hook.handle_bodies(), vec![Vec::<u8>::new()]);
    assert!(hook.refusals().is_empty());
}

#[tokio::test]
async fn every_proper_prefix_of_the_seed_is_documented_ok_byte_exact() {
    let seed = unauthorized_body();
    for len in 1..seed.len() {
        let wire = request_with_body(&seed[..len]);
        let case = format!("prefix_{len}");
        let (hook, status) = exchange(&case, &wire).await;
        assert_eq!(
            status,
            Some(200),
            "case {case}: status; hex {}",
            hex_head(&wire)
        );
        assert_eq!(
            hook.handle_bodies(),
            vec![seed[..len].to_vec()],
            "case {case}: received body"
        );
        assert!(hook.refusals().is_empty(), "case {case}: refusals");
    }
}

#[tokio::test]
async fn every_replaced_body_byte_is_passed_through_byte_exact() {
    let seed = unauthorized_body();
    const REPLACEMENTS: [u8; 4] = [0x00, 0xff, 0x7f, 0x80];
    for byte in REPLACEMENTS {
        for (offset, slot) in seed.iter().enumerate() {
            if *slot == byte {
                continue; // no-op flip: the seed byte already matches
            }
            let mut body = seed.to_vec();
            body[offset] = byte;
            let wire = request_with_body(&body);
            let case = format!("replace_{byte:02x}_{offset}");
            let (hook, status) = exchange(&case, &wire).await;
            assert_eq!(
                status,
                Some(200),
                "case {case}: status; hex {}",
                hex_head(&wire)
            );
            assert_eq!(
                hook.handle_bodies(),
                vec![body],
                "case {case}: received body must equal the mutated wire body"
            );
            assert!(hook.refusals().is_empty(), "case {case}: refusals");
        }
    }
}

#[tokio::test]
async fn random_bodies_are_passed_through_byte_exact() {
    let mut prng = Xorshift::new(0x2188_feed_c0de_u64);
    for index in 0..16 {
        let len = 1 + prng.below(64);
        let body: Vec<u8> = (0..len).map(|_| (prng.next_u64() & 0xff) as u8).collect();
        let wire = request_with_body(&body);
        let case = format!("random_{index}");
        let (hook, status) = exchange(&case, &wire).await;
        assert_eq!(
            status,
            Some(200),
            "case {case}: status; hex {}",
            hex_head(&wire)
        );
        assert_eq!(hook.handle_bodies(), vec![body], "case {case}: body");
        assert!(hook.refusals().is_empty(), "case {case}: refusals");
    }
}

#[tokio::test]
async fn inflated_declared_length_is_typed_413_without_handle() {
    for text in oversized_declared_lengths() {
        let wire = rewrite_declared_length(&seed_request(), &text);
        let case = format!("declared_{text}");
        let (hook, status) = exchange(&case, &wire).await;
        assert_eq!(
            status,
            Some(413),
            "case {case}: status; hex {}",
            hex_head(&wire)
        );
        assert!(
            hook.handle_bodies().is_empty(),
            "case {case}: refused body must not reach handle"
        );
        assert_eq!(
            hook.refusals(),
            vec![(ROUTE.as_bytes().to_vec(), 413u16)],
            "case {case}: refusal record"
        );
    }
}

/// A Content-Length the framing scanner cannot parse (non-digit or
/// checked-mul overflow, `src/framing/scanner.rs:150-159`) is refused by
/// `GuardedIo` at the head stage (`guarded_io.rs:203-216` `report_refusal` →
/// `reject(400)`) BEFORE `handle_login` runs. The refusal is therefore
/// observed through the production refusal hook installed on the guard
/// (`accept.rs:288-297`), not through the route handler: the `handle`
/// callback never runs.
#[tokio::test]
async fn unparseable_declared_length_is_typed_400() {
    let wire = rewrite_declared_length(&seed_request(), "999999999999999999999999");
    let (hook, status) = exchange("unparseable_declared_length", &wire).await;
    assert_eq!(
        status,
        Some(400),
        "case unparseable_declared_length: status; hex {}",
        hex_head(&wire)
    );
    assert!(hook.handle_bodies().is_empty());
    assert_eq!(
        hook.refusals(),
        vec![(ROUTE.as_bytes().to_vec(), 400u16)],
        "case unparseable_declared_length: scanner-stage refusal observed through the \
         guard refusal hook (framing/scanner.rs:150-159 -> guarded_io.rs:203-216)"
    );
}

#[tokio::test]
async fn wrong_method_is_typed_405_without_handle() {
    let wire = RequestModel::fixed("GET", ROUTE, &unauthorized_body()).encode();
    let (hook, status) = exchange("wrong_method", &wire).await;
    assert_eq!(
        status,
        Some(405),
        "case wrong_method: status; hex {}",
        hex_head(&wire)
    );
    assert!(hook.handle_bodies().is_empty());
    assert_eq!(
        hook.refusals(),
        vec![(ROUTE.as_bytes().to_vec(), 405u16)],
        "case wrong_method: refusal record"
    );
}

#[tokio::test]
async fn trailing_second_producer_request_is_pipelined_documented_ok() {
    // Known framing behavior: the body reader consumes exactly the declared
    // length; the following bytes are a second, producer-built request (no
    // hand-typed fixture wire bytes).
    let seed = unauthorized_body();
    let mut wire = seed_request();
    wire.extend_from_slice(&request_with_body(b""));
    let (hook, status) = exchange("trailing_second_request", &wire).await;
    assert_eq!(
        status,
        Some(200),
        "case trailing_second_request: status; hex {}",
        hex_head(&wire)
    );
    let bodies = hook.handle_bodies();
    assert_eq!(
        bodies.first(),
        Some(&seed.to_vec()),
        "case trailing_second_request: first body must be the exact seed"
    );
    assert!(
        !bodies.is_empty() && bodies[1..].iter().all(Vec::is_empty),
        "case trailing_second_request: any second request must carry an empty body, got {:?}",
        bodies
    );
}

#[tokio::test]
async fn refusal_then_control_on_same_instance_keeps_state_clean() {
    let hook = Arc::new(RecordingRoutes::new());
    let refused_wire = rewrite_declared_length(&seed_request(), &oversized_declared_lengths()[0]);
    let status =
        exchange_with_hook("same_instance_refusal", &refused_wire, Arc::clone(&hook)).await;
    assert_eq!(
        status,
        Some(413),
        "case same_instance_refusal: status; hex {}",
        hex_head(&refused_wire)
    );
    assert!(hook.handle_bodies().is_empty());
    assert_eq!(hook.refusals().len(), 1);
    let control_wire = seed_request();
    let seed = unauthorized_body();
    let status =
        exchange_with_hook("same_instance_control", &control_wire, Arc::clone(&hook)).await;
    assert_eq!(
        status,
        Some(200),
        "case same_instance_control: status; hex {}",
        hex_head(&control_wire)
    );
    assert_eq!(hook.handle_bodies(), vec![seed.to_vec()]);
    assert_eq!(hook.refusals().len(), 1);
}
