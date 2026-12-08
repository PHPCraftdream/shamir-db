//! Thread-local armed counting allocator.
//!
//! Searched the whole test binary for an existing `#[global_allocator]`
//! before adding this: none exists in this crate or any module compiled into
//! its test binary (matches exist only in other crates' benches/tests, e.g.
//! shamir-vector and shamir-bench-utils, which are separate binaries), so a
//! test-only counting allocator is safe to install here.
//!
//! Only allocations made on the *arming thread* while armed are counted, so
//! parallel test threads never perturb the measurement. Used around exactly
//! one synchronous case: a head that exceeds the scanner byte budget must be
//! refused having allocated no more than the budget allows (the cap is
//! checked per pushed byte at `src/framing/scanner.rs:54` before the buffer
//! can grow past `max_bytes`).

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::atomic::{AtomicUsize, Ordering};

struct CountingAllocator;

static THREAD_ARMED_BYTES: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    static ARMED: Cell<bool> = const { Cell::new(false) };
}

// SAFETY: the allocator only observes `layout.size()` and otherwise
// forwards to the system allocator, which is itself a valid GlobalAlloc.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if ARMED.with(Cell::get) {
            THREAD_ARMED_BYTES.fetch_add(layout.size(), Ordering::Relaxed);
        }
        // SAFETY: caller of GlobalAlloc::alloc upholds the layout contract.
        System.alloc(layout)
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        // SAFETY: pointer/layout pair comes from the matching alloc call.
        System.dealloc(pointer, layout)
    }
}

#[global_allocator]
static HOSTILE_TEST_ALLOCATOR: CountingAllocator = CountingAllocator;

/// Arms allocation counting on the current thread until dropped.
pub(crate) struct ArmGuard {
    _private: (),
}

impl ArmGuard {
    /// Arms counting and resets the per-case byte counter.
    pub(crate) fn arm() -> Self {
        THREAD_ARMED_BYTES.store(0, Ordering::Relaxed);
        ARMED.with(|armed| armed.set(true));
        Self { _private: () }
    }
}

impl Drop for ArmGuard {
    fn drop(&mut self) {
        ARMED.with(|armed| armed.set(false));
    }
}

/// Total bytes allocated on the arming thread since [`ArmGuard::arm`].
pub(crate) fn allocated_bytes_during() -> usize {
    THREAD_ARMED_BYTES.load(Ordering::Relaxed)
}
