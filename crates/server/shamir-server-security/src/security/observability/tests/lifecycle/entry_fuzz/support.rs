//! Fixture: a real observability listener over a TempDir-backed ShamirDb,
//! spawned with the production `spawn_with_byte_budget`, plus a raw TCP
//! writer whose outcomes are typed (response status, clean EOF, or reset).

use std::sync::Arc;
use std::time::Duration;

use shamir_db::{ShamirDb, SystemStoreConfig};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use crate::byte_budget::ByteBudget;
use crate::observability::{spawn_with_byte_budget, ObservabilityHandle, ObservabilityState};

/// Two-second deadline per phase. A timeout cannot preempt a CPU loop that
/// never awaits; every loop in this suite is bounded by construction.
pub(crate) const PHASE_BOUND: Duration = Duration::from_secs(2);

/// What one raw exchange produced.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum RawOutcome {
    /// A parseable response status line arrived.
    Response(u16),
    /// The server closed the connection without a response.
    Eof,
    /// The read phase failed (connection reset by the peer).
    Reset(String),
}

/// Spawns the real observability server on a loopback ephemeral port with
/// a FINITE byte budget (`ByteBudget::new(Some(FUZZ_BUDGET_CAP))`, the
/// constructor used by the sibling budget tests). The clone returned to
/// the caller shares the same `Arc` state, so `cap()` is the public
/// observable budget state asserted here. Note: this budget is sampled by
/// response-scrape gauge rendering only — it is not a per-request
/// admission budget, so no per-hostile-input reservation is asserted.
pub(crate) const FUZZ_BUDGET_CAP: usize = 64 * 1024;

pub(crate) async fn spawn_server() -> (TempDir, ObservabilityHandle, ByteBudget) {
    let dir = TempDir::new().expect("tempdir");
    let db = ShamirDb::init(SystemStoreConfig::Fjall(dir.path().join("system")))
        .await
        .expect("init db");
    let budget = ByteBudget::new(Some(FUZZ_BUDGET_CAP));
    let handle = spawn_with_byte_budget(
        "127.0.0.1:0".parse().expect("addr"),
        ObservabilityState::new(),
        false,
        None,
        Some(budget.clone()),
        Some(Arc::new(db)),
        false,
    )
    .await
    .expect("spawn observability");
    (dir, handle, budget)
}

fn status_of(bytes: &[u8]) -> Option<u16> {
    std::str::from_utf8(bytes)
        .ok()?
        .lines()
        .next()
        .and_then(|line| line.split(' ').nth(1))
        .and_then(|code| code.parse::<u16>().ok())
}

/// Writes `payload` to the bound address, half-closes, and reads until EOF
/// under the two-second deadline. Every phase timeout is a typed test
/// failure naming the case and the input hex, never a refusal.
pub(crate) async fn raw_exchange(
    handle: &ObservabilityHandle,
    case: &str,
    payload: &[u8],
) -> RawOutcome {
    let stream =
        match tokio::time::timeout(PHASE_BOUND, TcpStream::connect(handle.bound_addr)).await {
            Ok(Ok(stream)) => stream,
            Ok(Err(error)) => panic!(
                "case {case}: connect failed: {error}; hex {}",
                hex_of(payload)
            ),
            Err(_) => panic!(
                "case {case}: connect exceeded 2s (watchdog only fires at await points); hex {}",
                hex_of(payload)
            ),
        };
    let (mut reader, mut writer) = tokio::io::split(stream);
    // A server that refuses early (e.g. oversized head) may close before the
    // write finishes, so a write-phase error is NOT a verdict by itself: the
    // read phase below classifies the exchange by what the server answered.
    // The write outcome is recorded and every phase timeout is a failure
    // naming the case and the input hex, never a refusal.
    let write_result = match tokio::time::timeout(PHASE_BOUND, async {
        let written = writer.write_all(payload).await;
        let shutdown = writer.shutdown().await;
        (written, shutdown)
    })
    .await
    {
        Ok(result) => result,
        Err(_) => panic!(
            "case {case}: write exceeded 2s (watchdog only fires at await points); hex {}",
            hex_of(payload)
        ),
    };
    let write_failed = matches!(write_result, (Err(_), _) | (_, Err(_)));
    let mut output = Vec::new();
    let outcome = match tokio::time::timeout(PHASE_BOUND, reader.read_to_end(&mut output)).await {
        Err(_) => panic!(
            "case {case}: read exceeded 2s (watchdog only fires at await points); hex {}",
            hex_of(payload)
        ),
        Ok(Err(error)) => RawOutcome::Reset(format!(
            "case {case}: read error: {error}; hex {}",
            hex_of(payload)
        )),
        Ok(Ok(_written)) => match status_of(&output) {
            Some(status) => RawOutcome::Response(status),
            // read_to_end returns the byte count; any count with no
            // parseable status line is a clean close (Eof).
            None => RawOutcome::Eof,
        },
    };
    // A failed write is only acceptable when the server actually answered
    // (typed response) or closed cleanly before the write could finish —
    // an observed early refusal/close. A reset with no observed answer
    // means the exchange produced nothing usable: fail, never pass.
    if write_failed {
        match &outcome {
            RawOutcome::Response(_) | RawOutcome::Eof => {}
            RawOutcome::Reset(detail) => panic!(
                "case {case}: write failed and no typed response or clean EOF was observed \
                 ({detail}); hex {}",
                hex_of(payload)
            ),
        }
    }
    outcome
}

/// Hex-encodes at most the first 128 bytes for failure messages.
pub(crate) fn hex_of(input: &[u8]) -> String {
    let end = input.len().min(128);
    let mut out = String::new();
    for byte in &input[..end] {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}
