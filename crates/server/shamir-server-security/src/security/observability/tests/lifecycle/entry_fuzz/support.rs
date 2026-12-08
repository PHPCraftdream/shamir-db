//! Fixture: a real observability listener over a TempDir-backed ShamirDb,
//! spawned with the production `spawn_with_byte_budget`, plus a raw TCP
//! writer whose outcomes are typed (response status + decoded body bytes,
//! clean EOF, malformed response, or reset).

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
    /// A parseable response head arrived: status code plus the decoded body
    /// bytes (Content-Length trimmed or chunk-decoded; body is raw bytes,
    /// never assumed UTF-8). Framing defects are never folded into an
    /// empty/truncated body here — they surface as `Malformed` instead.
    Response(u16, Vec<u8>),
    /// The server closed the connection without sending anything.
    Eof,
    /// The server sent nonempty bytes that are not a parseable HTTP
    /// response head. This is always a test failure, never an EOF pass.
    Malformed(String),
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

/// Splits the raw output at the first `\r\n\r\n`; only the head must be
/// UTF-8/ASCII — body bytes stay raw.
fn split_head(output: &[u8]) -> Option<(&str, &[u8])> {
    let head_end = output.windows(4).position(|window| window == b"\r\n\r\n")?;
    let head = std::str::from_utf8(&output[..head_end]).ok()?;
    Some((head, &output[head_end + 4..]))
}

/// Parses only the status line (`HTTP/x.y CODE ...`) as ASCII.
fn status_line_code(head: &str) -> Option<u16> {
    let line = head.lines().next()?;
    let mut parts = line.split(' ');
    let version = parts.next()?;
    if !version.starts_with("HTTP/") {
        return None;
    }
    parts.next()?.parse::<u16>().ok()
}

/// Decodes the body honoring the response's own framing: chunked transfer
/// encoding is de-chunked exactly; a Content-Length trims the raw bytes;
/// otherwise everything after the head is the body (Connection: close).
/// Every framing defect (invalid Content-Length, truncated body, bad chunk
/// hex, incomplete chunk/CRLF, missing terminal chunk or malformed trailer
/// section) is an `Err` — the caller must classify it as `Malformed`, never
/// fall back to an empty or silently truncated body.
fn body_bytes(head: &str, rest: &[u8]) -> Result<Vec<u8>, String> {
    let mut content_length = None;
    let mut chunked = false;
    for line in head.lines().skip(1) {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let name = name.trim().to_ascii_lowercase();
        let value = value.trim();
        if name == "content-length" {
            match value.parse::<usize>() {
                Ok(len) => content_length = Some(len),
                Err(_) => return Err(format!("invalid Content-Length header value {value:?}")),
            }
        }
        if name == "transfer-encoding" && value.to_ascii_lowercase().contains("chunked") {
            chunked = true;
        }
    }
    if chunked {
        return decode_chunks(rest);
    }
    match content_length {
        Some(len) => {
            if rest.len() < len {
                return Err(format!(
                    "Content-Length {len} exceeds the {available} body bytes received",
                    available = rest.len()
                ));
            }
            Ok(rest[..len].to_vec())
        }
        None => Ok(rest.to_vec()),
    }
}

/// Minimal exact chunked-body decoder: `size\r\n data \r\n` repeats until a
/// zero-size chunk; the terminal chunk is valid only when a proper final
/// CRLF or a CRLF-terminated trailer section follows it. Any bad hex,
/// incomplete chunk data, missing chunk CRLF, missing terminal chunk or
/// malformed trailer section is an error, never a silent truncation.
fn decode_chunks(mut rest: &[u8]) -> Result<Vec<u8>, String> {
    let mut body = Vec::new();
    loop {
        let Some(line_end) = rest.windows(2).position(|window| window == b"\r\n") else {
            return Err(String::from(
                "chunked body ended inside a chunk-size line (no CRLF)",
            ));
        };
        let size_text = std::str::from_utf8(&rest[..line_end])
            .map_err(|_| String::from("chunk-size line is not ASCII"))?;
        let size_token = size_text.split(';').next().unwrap_or("");
        if size_token.is_empty()
            || !size_token.bytes().all(|byte| byte.is_ascii_hexdigit())
            || size_token.len() > 16
        {
            return Err(format!("chunk-size token {size_text:?} is not valid hex"));
        }
        let size = usize::from_str_radix(size_token, 16)
            .map_err(|_| format!("chunk-size token {size_text:?} does not parse as hex"))?;
        rest = &rest[line_end + 2..];
        if size > rest.len() {
            return Err(format!(
                "chunk of {size} bytes exceeds the {} bytes remaining",
                rest.len()
            ));
        }
        body.extend_from_slice(&rest[..size]);
        rest = &rest[size..];
        if size == 0 {
            // Terminal chunk: a proper final CRLF (or a trailer section of
            // CRLF-terminated lines) must have been observed.
            if !rest.is_empty() {
                if !rest.ends_with(b"\r\n") {
                    return Err(String::from(
                        "terminal chunk trailer section does not end with CRLF",
                    ));
                }
                for (index, byte) in rest.iter().enumerate() {
                    if *byte == b'\n' && (index == 0 || rest[index - 1] != b'\r') {
                        return Err(String::from(
                            "terminal chunk trailer section contains a bare LF",
                        ));
                    }
                    if *byte == b'\r' && rest.get(index + 1) != Some(&b'\n') {
                        return Err(String::from(
                            "terminal chunk trailer section contains a bare CR",
                        ));
                    }
                }
            }
            return Ok(body);
        }
        if rest.len() < 2 || &rest[..2] != b"\r\n" {
            return Err(String::from("chunk data is not terminated by CRLF"));
        }
        rest = &rest[2..];
    }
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
        Ok(Ok(_written)) if output.is_empty() => RawOutcome::Eof,
        Ok(Ok(_written)) => {
            // read_to_end returned bytes: either a typed response head plus
            // body, or malformed nonempty output (explicit failure).
            match split_head(&output).map(|(head, rest)| (status_line_code(head), head, rest)) {
                Some((Some(status), head, rest)) => match body_bytes(head, rest) {
                    Ok(body) => RawOutcome::Response(status, body),
                    Err(detail) => RawOutcome::Malformed(format!(
                        "case {case}: response body framing invalid: {detail}; \
                         raw hex {}",
                        hex_of(&output)
                    )),
                },
                _ => RawOutcome::Malformed(format!(
                    "case {case}: nonempty output is not a parseable HTTP response; \
                     raw hex {}",
                    hex_of(&output)
                )),
            }
        }
    };
    // A failed write is only acceptable when the server actually answered
    // (typed response) or closed cleanly before the write could finish —
    // an observed early refusal/close. A reset with no observed answer
    // means the exchange produced nothing usable: fail, never pass.
    if write_failed {
        match &outcome {
            RawOutcome::Response(_, _) | RawOutcome::Eof => {}
            RawOutcome::Malformed(detail) | RawOutcome::Reset(detail) => panic!(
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
