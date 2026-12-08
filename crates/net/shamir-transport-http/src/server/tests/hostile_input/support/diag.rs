//! Failure diagnostics: case name, offset where applicable, hex input
//! truncated to 128 bytes. Never includes machine paths.

/// Hex-encodes at most the first 128 bytes of `input`, marking truncation.
pub(crate) fn hex_head(input: &[u8]) -> String {
    let end = input.len().min(128);
    let mut out = String::with_capacity(end * 2 + 3);
    for byte in &input[..end] {
        out.push_str(&format!("{byte:02x}"));
    }
    if input.len() > end {
        out.push_str("..+");
    }
    out
}

/// Builds a failure message with case name, optional byte offset and the
/// truncated hex input.
pub(crate) fn case_failure(
    case: &str,
    offset: Option<usize>,
    input: &[u8],
    detail: &str,
) -> String {
    let prefix = match offset {
        Some(offset) => format!("case {case} offset {offset}"),
        None => format!("case {case}"),
    };
    format!("{prefix}: {detail}; hex {}", hex_head(input))
}
