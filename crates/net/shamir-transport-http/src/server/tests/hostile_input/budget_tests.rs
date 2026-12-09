//! Typed accounting invariants of the shared body budget
//! (`src/budget.rs`), exercised directly around the reservation lifecycle
//! the pre-auth service relies on (`src/server/service.rs:186-244`).

use crate::budget::BodyBudget;
use std::sync::Arc;

#[test]
fn reservation_lifecycle_returns_budget_to_baseline() {
    let budget = Arc::new(BodyBudget::new(1024));
    assert_eq!(budget.in_use(), 0, "fresh budget starts at baseline");
    {
        let reservation = budget
            .try_reserve(256)
            .expect("256 bytes fit into a 1024 budget");
        assert_eq!(reservation.reserved_bytes(), 256);
        assert_eq!(budget.in_use(), 256, "in_use must reflect the reservation");
    }
    assert_eq!(
        budget.in_use(),
        0,
        "dropping the reservation must return the budget to baseline"
    );
}

#[test]
fn over_cap_reservation_is_typed_none_and_changes_nothing() {
    let budget = Arc::new(BodyBudget::new(64));
    assert!(
        budget.try_reserve(65).is_none(),
        "a reservation above the cap must fail without panicking"
    );
    assert_eq!(
        budget.in_use(),
        0,
        "a failed reservation must leave the accounting untouched"
    );
    let reservation = budget.try_reserve(64).expect("exact-cap reservation fits");
    assert!(
        budget.try_reserve(1).is_none(),
        "a second reservation over an exhausted cap must fail"
    );
    assert_eq!(
        budget.in_use(),
        64,
        "failed second reservation must not change in_use"
    );
    drop(reservation);
    assert_eq!(budget.in_use(), 0);
}

#[test]
fn grow_is_typed_and_cap_bounded() {
    let budget = Arc::new(BodyBudget::new(32));
    let mut reservation = budget.try_reserve(16).expect("first half fits");
    assert!(
        reservation.grow(16),
        "growing to the exact cap must succeed"
    );
    assert_eq!(reservation.reserved_bytes(), 32);
    assert!(
        !reservation.grow(1),
        "growing past the cap must fail without panicking"
    );
    assert_eq!(
        reservation.reserved_bytes(),
        32,
        "a failed grow must keep the reservation intact"
    );
    assert_eq!(budget.in_use(), 32, "failed grow must not change in_use");
    drop(reservation);
    assert_eq!(budget.in_use(), 0);
}

#[test]
fn independent_reservations_share_one_cap() {
    let budget = Arc::new(BodyBudget::new(100));
    let first = budget.try_reserve(60).expect("first fits");
    let second = budget.try_reserve(40).expect("second fits exactly");
    assert!(
        budget.try_reserve(1).is_none(),
        "the shared cap must bind across reservations"
    );
    assert_eq!(budget.in_use(), 100);
    drop(first);
    assert_eq!(budget.in_use(), 40);
    let again = budget.try_reserve(60).expect("freed room allows the retry");
    assert_eq!(budget.in_use(), 100);
    drop(again);
    drop(second);
    assert_eq!(budget.in_use(), 0);
}
