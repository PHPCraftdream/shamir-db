//! Stack budget of the request decoder on nested batches.
//!
//! The raw walk admits `MAX_RAW_WIRE_DEPTH` containers and the planner checks
//! `max_nesting_depth` only after decoding, so the typed decoder must survive
//! the deepest admitted body on a 2 MiB stack (tokio's default worker stack).
//! An overflow aborts the process, which nextest reports for that test alone.

use rmpv::Value;
use shamir_query_types::wire::db_message::CURRENT_QUERY_LANG_VERSION;
use shamir_query_types::wire::preflight::raw_cursor::MAX_RAW_WIRE_DEPTH;
use shamir_query_types::wire::preflight::{decode_db_request, RequestDecodeError};

const WORKER_STACK: usize = 2 * 1024 * 1024;
/// Request, payload, root batch and the innermost empty `queries` map.
const FIXED_CONTAINERS: usize = 4;
/// `queries`, entry, op, sub-batch and batch maps of one nesting level.
const CONTAINERS_PER_LEVEL: usize = 5;
const DEEPEST: usize = (MAX_RAW_WIRE_DEPTH - FIXED_CONTAINERS) / CONTAINERS_PER_LEVEL;

fn map(items: Vec<(u64, Value)>) -> Value {
    Value::Map(
        items
            .into_iter()
            .map(|(id, value)| (Value::from(id), value))
            .collect(),
    )
}

fn batch(queries: Value) -> Value {
    map(vec![
        (0, Value::from(0)),
        (2, Value::from(false)),
        (7, queries),
        (8, Value::from(true)),
    ])
}

/// `Execute` with `levels` batches nested in each other (`BatchOp` id 66).
fn nested_execute(levels: usize) -> Vec<u8> {
    let mut current = batch(map(Vec::new()));
    for _ in 0..levels {
        let op = map(vec![(66, map(vec![(0, current), (1, map(Vec::new()))]))]);
        let entry = map(vec![(0, op), (1, Value::from(true))]);
        current = batch(map(vec![(0, entry)]));
    }
    let body = map(vec![(
        2,
        map(vec![
            (0, Value::from(u64::from(CURRENT_QUERY_LANG_VERSION))),
            (1, Value::from("main")),
            (2, current),
        ]),
    )]);
    let mut bytes = Vec::new();
    rmpv::encode::write_value(&mut bytes, &body).expect("raw nested request");
    bytes
}

fn decodes_on_worker_stack(levels: usize) {
    let bytes = nested_execute(levels);
    std::thread::Builder::new()
        .stack_size(WORKER_STACK)
        .spawn(move || {
            decode_db_request(&bytes).unwrap_or_else(|error| panic!("{levels} levels: {error}"));
        })
        .expect("spawn decoder thread")
        .join()
        .expect("decoder thread");
}

#[test]
fn ten_nested_batches_fit_a_worker_stack() {
    decodes_on_worker_stack(10);
}

#[test]
fn twenty_five_nested_batches_fit_a_worker_stack() {
    decodes_on_worker_stack(25);
}

#[test]
fn deepest_admitted_nested_batch_fits_a_worker_stack() {
    decodes_on_worker_stack(DEEPEST);
}

#[test]
fn one_level_past_the_deepest_is_refused_before_typed_decode() {
    assert!(matches!(
        decode_db_request(&nested_execute(DEEPEST + 1)),
        Err(RequestDecodeError::NumericDepth(_))
    ));
}
