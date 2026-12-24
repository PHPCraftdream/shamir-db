use loom::thread;

use super::ByteBudget;

/// Two reservations race for one byte of room: never both, and everything is
/// returned. The wake-up of a parked `acquire` is tokio's and is not modelled.
#[test]
fn loom_model_reservations_stay_under_cap() {
    loom::model(|| {
        let budget = ByteBudget::new(Some(3));
        let other = budget.clone();
        let second = thread::spawn(move || {
            let guard = other.try_cas(2, 3);
            assert!(other.used() <= 3);
            drop(guard);
        });
        let guard = budget.try_cas(2, 3);
        assert!(budget.used() <= 3);
        drop(guard);
        second.join().unwrap();

        assert_eq!(budget.used(), 0);
    });
}

/// A narrowed reservation gives back its difference exactly once.
#[test]
fn loom_model_shrink_releases_once() {
    loom::model(|| {
        let budget = ByteBudget::new(Some(4));
        let other = budget.clone();
        let second = thread::spawn(move || drop(other.try_cas(1, 4)));
        if let Some(mut guard) = budget.try_cas(3, 4) {
            guard.shrink_to(1);
        }
        second.join().unwrap();

        assert_eq!(budget.used(), 0);
    });
}
