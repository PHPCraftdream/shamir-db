//! Shared hostile-case harness: watchdog threads, hex rendering, refusal
//! assertions for the base58 / RecordId grammar lane.
//!
//! The watchdog cannot preempt a CPU loop that never awaits; it only fails
//! the test when the worker thread misses the deadline.

use crate::types::base::Base58Error;
use crate::types::record_id::RecordIdError;
use std::panic;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

pub(crate) const WATCHDOG: Duration = Duration::from_secs(2);
const WORKER_STACK: usize = 32 * 1024 * 1024;
const HEX_INPUT_MAX: usize = 128;

/// Renders at most the first 128 bytes of `input` as hex for failure text.
pub(crate) fn input_hex(input: &[u8]) -> String {
    let take = input.len().min(HEX_INPUT_MAX);
    let mut out = String::new();
    for byte in &input[..take] {
        out.push_str(&format!("{:02x}", byte));
    }
    if input.len() > take {
        out.push_str("...(truncated)");
    }
    out
}

/// `RecordIdError`'s inner `Base58Error` field is private, so the refusal
/// class is observed through its Display text.
pub(crate) fn refusal_class(err: &RecordIdError) -> &'static str {
    let text = err.to_string();
    if text.starts_with("Invalid decoded length") {
        "length"
    } else if text.starts_with("Invalid base58 string") {
        "decode"
    } else {
        "unknown"
    }
}

/// The class `from_str` must report for the same input, given the variant
/// `decode16` refused it with.
pub(crate) fn expected_class(e: &Base58Error) -> &'static str {
    match e {
        Base58Error::DecodeError(_) => "decode",
        Base58Error::InvalidLength { .. } => "length",
    }
}

/// Runs ONE hostile case on a dedicated large-stack worker thread.
/// `diag_hex` is the hex of the ACTUAL tested input (truncated at 128 input
/// bytes by `input_hex`), passed owned so callers can move that same input
/// into the body without a borrow/move conflict. `body` returns
/// `Err(detail)` when the case's oracle fails; on watchdog expiry the test
/// fails naming the case and the input hex.
pub(crate) fn run_case(
    name: &str,
    diag_hex: String,
    body: impl FnOnce() -> Result<(), String> + Send + 'static,
) {
    let (tx, rx) = mpsc::channel::<Result<(), String>>();
    let worker = thread::Builder::new()
        .name(name.to_string())
        .stack_size(WORKER_STACK)
        .spawn(move || {
            let outcome = panic::catch_unwind(panic::AssertUnwindSafe(body))
                .unwrap_or_else(|e| Err(format!("case panicked: {e:?}")));
            let _ = tx.send(outcome);
        })
        .expect("spawn hostile-case worker");
    match rx.recv_timeout(WATCHDOG) {
        Ok(Ok(())) => {}
        Ok(Err(detail)) => {
            panic!("hostile case '{name}' failed: {detail}; input hex: {diag_hex}");
        }
        Err(mpsc::RecvTimeoutError::Timeout) => {
            panic!(
                "hostile case '{name}' did not terminate within {WATCHDOG:?}; input hex: {diag_hex}",
            );
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            let _ = worker.join();
            panic!("hostile case '{name}' worker died without a verdict");
        }
    }
    let _ = worker.join();
}
