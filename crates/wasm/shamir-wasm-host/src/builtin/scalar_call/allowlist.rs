use shamir_types::types::value::QueryValue;

/// Ceiling on a string result, the funclib string amplification bound.
pub(crate) const MAX_RESULT_BYTES: u64 = 1 << 20;

/// Argument and result kinds the host accepts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ScalarKind {
    Str,
    Int,
    Bool,
}

/// One registry function a guest may call.
pub(crate) struct AllowedScalar {
    pub(crate) name: &'static str,
    pub(crate) params: &'static [ScalarKind],
    pub(crate) result: ScalarKind,
    /// Upper bound of the result bytes for checked arguments, charged as fuel
    /// before the call; `None` when the result cannot fit under the ceiling.
    pub(crate) output_bound: fn(&[QueryValue]) -> Option<u64>,
}

/// The whole reachable surface of the registry.
pub(crate) const ALLOWED_SCALARS: &[AllowedScalar] = &[
    AllowedScalar {
        name: "strings/byte_length",
        params: &[ScalarKind::Str],
        result: ScalarKind::Int,
        output_bound: |_| Some(9),
    },
    AllowedScalar {
        name: "strings/contains",
        params: &[ScalarKind::Str, ScalarKind::Str],
        result: ScalarKind::Bool,
        output_bound: |_| Some(1),
    },
    AllowedScalar {
        name: "strings/lower",
        params: &[ScalarKind::Str],
        result: ScalarKind::Str,
        // lowercasing grows a character by at most half
        output_bound: |args| Some(first_len(args).saturating_mul(2)),
    },
    AllowedScalar {
        name: "strings/repeat",
        params: &[ScalarKind::Str, ScalarKind::Int],
        result: ScalarKind::Str,
        output_bound: repeat_bound,
    },
];

/// The allowlisted function with exactly these name bytes.
pub(crate) fn allowed(name: &[u8]) -> Option<&'static AllowedScalar> {
    ALLOWED_SCALARS
        .iter()
        .find(|entry| entry.name.as_bytes() == name)
}

fn first_len(args: &[QueryValue]) -> u64 {
    match args.first() {
        Some(QueryValue::Str(text)) => text.len() as u64,
        _ => 0,
    }
}

/// Exact result length; a negative count is left to the function to refuse.
fn repeat_bound(args: &[QueryValue]) -> Option<u64> {
    let count = match args.get(1) {
        Some(QueryValue::Int(count)) => u64::try_from(*count).unwrap_or(0),
        _ => 0,
    };
    first_len(args)
        .checked_mul(count)
        .filter(|total| *total <= MAX_RESULT_BYTES)
}
