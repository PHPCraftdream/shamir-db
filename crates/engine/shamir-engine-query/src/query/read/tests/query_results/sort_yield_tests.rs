//! A large ORDER BY sorts off the worker and gives the same order.

use std::future::{poll_fn, Future};
use std::pin::pin;

use shamir_query_types::read::{FieldId, FieldTarget, IdPath};
use shamir_types::core::interner::Interner;
use shamir_types::types::common::{new_map, TMap};
use shamir_types::types::value::QueryValue;

use crate::query::read::order::apply_order_by_qv_yielding;
use crate::query::read::{apply_order_by_qv, OrderBy};

/// The future's output and how often it gave its worker back.
async fn yields<F: Future>(future: F) -> (F::Output, usize) {
    let mut future = pin!(future);
    let mut pending = 0;
    let output = poll_fn(|cx| {
        let poll = future.as_mut().poll(cx);
        pending += usize::from(poll.is_pending());
        poll
    })
    .await;
    (output, pending)
}

#[tokio::test]
async fn a_large_sort_yields_and_keeps_the_order() {
    let interner = Interner::new();
    let key = interner.touch_ind("n").unwrap().into_key();
    let order_by = OrderBy::asc(FieldTarget::Source(
        IdPath::new(vec![FieldId::new(key.id()).unwrap()]).unwrap(),
    ));
    // 7919 is prime to the row count, so every value appears once.
    let rows: Vec<QueryValue> = (0..10_000_i64)
        .map(|i| {
            let mut row = new_map();
            row.insert("n".to_string(), QueryValue::Int(i * 7919 % 10_000));
            QueryValue::Map(row)
        })
        .collect();
    let slots: TMap<u64, String> = new_map();

    let mut expected = rows.clone();
    apply_order_by_qv(&mut expected, &order_by, &interner, &slots);
    let mut sorted = rows;
    let (result, pending) = yields(apply_order_by_qv_yielding(
        &mut sorted,
        None,
        None,
        &order_by,
        &interner,
        None,
        &slots,
    ))
    .await;
    result.unwrap();
    assert_eq!(sorted, expected);
    assert!(pending >= 3, "yielded {pending} times");
}
