//! Shared harness for the hostile-input codec suite.
//!
//! Allocation findings: the crate source contains no `#[global_allocator]`,
//! so allocation behaviour is not observable through allocator hooks here.
//! All allocation-amplification claims in this suite are derived from
//! production source constants instead of measured caps:
//!
//! - `QueryValue` deserialization caps only the *initial* reserve at
//!   `SANE_PREALLOC_CAP = 4096` (`shamir-types/src/types/value.rs:115-120`,
//!   applied at the `visit_seq` / `visit_map` visitors); eventual growth of
//!   the decoded containers is uncapped.
//! - `decode_error_list` allocates `Vec::with_capacity(items.len())`
//!   (`codecs/decode.rs:75-79`) and the field path allocates
//!   `Vec::with_capacity(parts.len())` (`codecs/decode.rs:104-110`), both
//!   straight from actual decoded lengths with no separate count cap.
//! - `decode_validation_result` (`codecs/decode.rs:31`) is a stateless,
//!   hand-projection entry point: it has no published mutable state or
//!   reservation API, so no state or reservation assertions are made.
//!
//! The watchdog runs each hostile case on a dedicated worker thread with a
//! 2-second timeout and a large (32 MiB) stack so that deep structural
//! trees and large allocations do not overflow the default stack.
//!
//! Honesty note on timeouts: a worker thread stuck in a CPU loop is NOT
//! preempted or reclaimed by this watchdog. On timeout the harness prints
//! the case name, offset/byte (when meaningful, else N/A) and the input
//! hex (truncated at 128 bytes), then aborts the process so the hang is
//! attributed; it cannot unwind or free the stuck thread. This
//! abort-on-timeout behaviour is retained deliberately.
//!
//! Every failed assertion (worker error, recovered worker panic, or
//! timeout) reports the case name, the mutation offset and byte when they
//! exist (offset/byte are N/A for whole-buffer cases), and the input hex
//! truncated at 128 bytes.
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::process;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use shamir_types::types::value::QueryValue;

use crate::validator::{decode_validation_result, validation_to_query_value, Validation};

/// Per-case watchdog timeout.
pub const GUARD_TIMEOUT: Duration = Duration::from_secs(2);

/// Worker stack size for hostile cases (deep trees / large buffers).
pub const GUARD_STACK: usize = 32 * 1024 * 1024;

/// Hexdump truncation point, in bytes.
pub const HEX_TRUNC: usize = 128;

/// Identifying context for one hostile case. Rendered on every failed
/// assertion: name, offset and byte when meaningful (`None` renders N/A),
/// and the input hex (first [`HEX_TRUNC`] bytes).
pub struct CaseCtx {
    /// Case label.
    pub name: String,
    /// Mutation offset in the encoded input, when meaningful.
    pub offset: Option<usize>,
    /// Replacement byte, when meaningful.
    pub byte: Option<u8>,
    /// Full input (hex rendering is truncated to [`HEX_TRUNC`]).
    pub hex: Vec<u8>,
}

impl CaseCtx {
    /// Context for a whole-buffer case (offset/byte N/A).
    pub fn new(name: impl Into<String>, bytes: &[u8]) -> Self {
        Self {
            name: name.into(),
            offset: None,
            byte: None,
            hex: bytes.to_vec(),
        }
    }

    /// Context for a single-byte replacement case at `offset`.
    pub fn at_byte(name: impl Into<String>, bytes: &[u8], offset: usize, byte: u8) -> Self {
        Self {
            name: name.into(),
            offset: Some(offset),
            byte: Some(byte),
            hex: bytes.to_vec(),
        }
    }

    /// Context for an offset-targeted structural case (byte N/A).
    pub fn at_offset(name: impl Into<String>, bytes: &[u8], offset: usize) -> Self {
        Self {
            name: name.into(),
            offset: Some(offset),
            byte: None,
            hex: bytes.to_vec(),
        }
    }

    fn describe(&self) -> String {
        let offset = match self.offset {
            Some(o) => o.to_string(),
            None => "N/A".to_string(),
        };
        let byte = match self.byte {
            Some(b) => format!("{b:#04x}"),
            None => "N/A".to_string(),
        };
        format!(
            "case={} offset={} byte={} input_hex={}",
            self.name,
            offset,
            byte,
            hex_prefix(&self.hex)
        )
    }
}

/// Deterministic xorshift64* PRNG (std-only), seeded from a constant.
pub struct XorShift(u64);

impl XorShift {
    /// Create a generator; a zero seed is bumped to a nonzero state.
    pub fn new(seed: u64) -> Self {
        Self(seed.max(1))
    }

    /// Next 64 pseudo-random bits.
    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// Fill `buf` with pseudo-random bytes.
    pub fn fill_bytes(&mut self, buf: &mut [u8]) {
        for chunk in buf.chunks_mut(8) {
            let word = self.next_u64().to_le_bytes();
            chunk.copy_from_slice(&word[..chunk.len()]);
        }
    }
}

/// Hex of the first [`HEX_TRUNC`] bytes, with an ellipsis when truncated.
pub fn hex_prefix(bytes: &[u8]) -> String {
    let n = bytes.len().min(HEX_TRUNC);
    let mut out = String::with_capacity(n * 2 + 3);
    for b in &bytes[..n] {
        out.push_str(&format!("{b:02x}"));
    }
    if bytes.len() > n {
        out.push_str("...");
    }
    out
}

fn panic_payload_text(payload: &Box<dyn std::any::Any + Send>) -> String {
    if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else if let Some(s) = payload.downcast_ref::<&'static str>() {
        (*s).to_string()
    } else {
        "opaque panic payload".to_string()
    }
}

/// Run one hostile case under the watchdog and return the worker's value.
///
/// The case runs on a dedicated worker thread with a [`GUARD_STACK`] stack
/// and a [`GUARD_TIMEOUT`] budget. `case` returns the accepted value `T`
/// directly; any recovered worker panic (or a case that panics on its own
/// `Err`, via [`guard_case`]) surfaces as a panic in the calling test
/// thread carrying the full [`CaseCtx`] description; a timeout additionally
/// aborts the process (see module doc: CPU loops are not preempted).
pub fn guarded<T, F>(ctx: CaseCtx, case: F) -> T
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    let (tx, rx) = mpsc::channel::<Result<T, String>>();
    let spawner = thread::Builder::new().stack_size(GUARD_STACK);
    let handle = spawner
        .spawn(move || {
            let outcome = catch_unwind(AssertUnwindSafe(case));
            let _ = tx.send(match outcome {
                Ok(value) => Ok(value),
                Err(payload) => Err(format!("worker panicked: {}", panic_payload_text(&payload))),
            });
        })
        .expect("spawn watchdog worker");
    let value = match rx.recv_timeout(GUARD_TIMEOUT) {
        Ok(Ok(value)) => value,
        Ok(Err(msg)) => panic!("hostile case failed: {} :: {msg}", ctx.describe()),
        Err(mpsc::RecvTimeoutError::Timeout) => {
            eprintln!("hostile case exceeded the watchdog: {}", ctx.describe());
            // Retained abort-on-timeout: the stuck thread cannot be
            // reclaimed; abort attributes the hang to this case.
            process::abort();
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            panic!("hostile case failed: {} :: worker lost", ctx.describe());
        }
    };
    // Normal completion: reap the worker thread.
    let _ = handle.join();
    value
}

/// [`guarded`] for a case that passes by returning `Ok(())` and fails by
/// returning an `Err` description (or by panicking). The `Err` is turned
/// into a panic INSIDE the worker thread so [`guarded`]'s
/// `catch_unwind` path reports it with the full [`CaseCtx`] context.
pub fn guard_case<F>(ctx: CaseCtx, case: F)
where
    F: FnOnce() -> Result<(), String> + Send + 'static,
{
    guarded(ctx, move || {
        if let Err(msg) = case() {
            panic!("case failed: {msg}");
        }
    });
}

/// Every hostile byte input must yield a typed decoder error (from either
/// the MessagePack decode or the validation decode) or an accepted value
/// that is stable under decode -> producer encode -> decode. Each branch
/// of this function is an asserted outcome; the value is accepted only
/// when the second decode reproduces the first result exactly.
pub fn check_bytes(bytes: &[u8]) -> Result<(), String> {
    let qv = match QueryValue::from_bytes(bytes) {
        Ok(qv) => qv,
        Err(_) => return Ok(()), // typed msgpack decode error
    };
    let outcome = match decode_validation_result(&qv) {
        Ok(outcome) => outcome,
        Err(_) => return Ok(()), // typed validator decode error
    };
    let rebuilt = Validation {
        errors: outcome.errors.clone(),
        stop: outcome.stop,
    };
    let bytes2 = match validation_to_query_value(&rebuilt).to_bytes() {
        Ok(b) => b,
        Err(e) => return Err(format!("re-encode failed: {e}")),
    };
    let qv2 = match QueryValue::from_bytes(&bytes2) {
        Ok(qv2) => qv2,
        Err(e) => return Err(format!("re-decode bytes failed: {e}")),
    };
    match decode_validation_result(&qv2) {
        Ok(outcome2) if outcome2.errors == outcome.errors && outcome2.stop == outcome.stop => {
            Ok(())
        }
        Ok(outcome2) => Err(format!(
            "accepted value is not decode/encode/decode stable: \
             first pass {} error(s), second pass {} error(s)",
            outcome.errors.len(),
            outcome2.errors.len()
        )),
        Err(e) => Err(format!("accepted value failed to re-decode: {e}")),
    }
}
