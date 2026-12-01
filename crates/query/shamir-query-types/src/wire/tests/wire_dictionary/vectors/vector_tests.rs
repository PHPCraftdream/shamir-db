//! Round B1 harness: asserts every shared numeric vector in
//! `numeric_vectors.json` against the Rust codec.
//!
//! Accept vectors: the hex is decoded with `wire_decode::<T>` through ONE
//! exhaustive type-dispatch table and the decoded value is re-encoded with
//! `wire_encode`; the re-encoded bytes must equal the hex exactly.
//! Reject vectors: the shared typed-error classifier of
//! `wire/codec/tests/derive/typed_error_contract.rs` must name the class
//! recorded in the vector's `error` field.
//!
//! No typed value is built in this file: the JSON vectors are the source.

use crate::admin::{ActivityRow, ListShapeStatsReq, ResetShapeStatsReq, ResourceRef};
use crate::batch::{BatchOp, QueryEntry};
use crate::read::filter::{Filter, FilterValue};
use crate::wire::codec::{wire_decode, StrictIdsError};
use crate::wire::ReplRequest;
use serde::de::DeserializeOwned;

// Reuse the SHARED classifier source without changing its visibility: the
// module is `pub(crate)` inside `wire::codec::tests`, so its contents are
// textually included inside a nested module here (a plain `#[path]` module
// would load the same file twice and trip `clippy::duplicate_mod`). One
// source, two inclusion sites, no copied oracle.
mod typed_error_contract {
    include!("../../../codec/tests/derive/typed_error_contract.rs");
}

use typed_error_contract::{matches, Expected};

/// Function-pointer aliases keep the dispatch tables readable
/// (`clippy::type_complexity`).
type RoundtripFn = fn(&[u8]) -> Result<Vec<u8>, String>;
type ObserveFn = fn(&[u8]) -> Option<Expected>;

const VECTORS_JSON: &str = include_str!("numeric_vectors.json");

/// Decode-then-re-encode one frame and require the exact original bytes.
fn roundtrip<T>(bytes: &[u8]) -> Result<Vec<u8>, String>
where
    T: DeserializeOwned + serde::Serialize,
{
    let value: T = wire_decode(bytes).map_err(|e| format!("decode failed: {e:?}"))?;
    crate::wire::codec::wire_encode(&value).map_err(|e| format!("re-encode failed: {e}"))
}

/// Observe the typed-error class of a failed decode, or `None` on success.
fn observe_reject<T: DeserializeOwned>(bytes: &[u8]) -> Option<Expected> {
    let error = wire_decode::<T>(bytes).err()?;
    classify(&error)
}

/// The exhaustive accept table: `(type name, roundtrip fn)`. Every accept
/// vector's `type` must appear here exactly once, and every entry must be
/// exercised by at least one vector.
const TABLE: &[(&str, RoundtripFn)] = &[
    ("Filter", roundtrip::<Filter>),
    ("FilterValue", roundtrip::<FilterValue>),
    ("ResourceRef", roundtrip::<ResourceRef>),
    ("BatchOp", roundtrip::<BatchOp>),
    ("QueryEntry", roundtrip::<QueryEntry>),
    ("ReplRequest", roundtrip::<ReplRequest>),
    ("ActivityRow", roundtrip::<ActivityRow>),
    ("ResetShapeStatsReq", roundtrip::<ResetShapeStatsReq>),
    ("ListShapeStatsReq", roundtrip::<ListShapeStatsReq>),
    // Item-3 scalar roots: plain std / serde_bytes types that `wire_decode`
    // already accepts at the root through `StrictIds` (scalar `deserialize_*`
    // calls and `deserialize_byte_buf` are forwarded unchanged); no new
    // production type is needed. `serde_bytes::ByteBuf` is an existing
    // dependency of this crate and encodes/decodes as a bin frame.
    ("u64", roundtrip::<u64>),
    ("i64", roundtrip::<i64>),
    ("f32", roundtrip::<f32>),
    ("f64", roundtrip::<f64>),
    ("String", roundtrip::<String>),
    ("serde_bytes::ByteBuf", roundtrip::<serde_bytes::ByteBuf>),
];

/// Reject dispatch: `(type name, classifier fn)`. `FilterValue` is the stable
/// decoded type whose shape satisfies the shared contract (unit variant at id 0,
/// payload variant at id 1), so all eight shared negative bytes are asserted
/// against it through the SAME classifier source as `typed_error_contract.rs`.
const REJECT_TABLE: &[(&str, ObserveFn)] = &[("FilterValue", observe_reject::<FilterValue>)];

fn expected_from_name(name: &str) -> Option<Expected> {
    match name {
        "invalid-identifier" => Some(Expected::InvalidIdentifier),
        "invalid-shape" => Some(Expected::InvalidShape),
        "multiple-entries" => Some(Expected::MultipleEntries),
        "decode" => Some(Expected::Decode),
        _ => None,
    }
}

/// Names of the observed class of a decode error: the unique `Expected`
/// accepted by the shared classifier.
fn classify<E>(error: &StrictIdsError<E>) -> Option<Expected> {
    [
        Expected::InvalidIdentifier,
        Expected::InvalidShape,
        Expected::MultipleEntries,
        Expected::Decode,
    ]
    .into_iter()
    .find(|&expected| matches(error, expected))
}

struct Vector {
    name: String,
    family: String,
    kind: String,
    ty: String,
    bytes: Vec<u8>,
    error: Option<String>,
}

fn parse_vector(value: &serde_json::Value) -> Result<Vector, String> {
    let obj = value
        .as_object()
        .ok_or_else(|| "entry is not a JSON object".to_string())?;
    let field = |key: &str| -> Result<String, String> {
        obj.get(key)
            .and_then(|v| v.as_str())
            .map(str::to_owned)
            .ok_or_else(|| format!("missing or non-string field `{key}`"))
    };
    let name = field("name")?;
    let family = field("family")?;
    let kind = field("kind")?;
    let ty = field("type")?;
    let hex = field("hex")?;
    if kind != "accept" && kind != "reject" {
        return Err(format!("`kind` must be `accept` or `reject`, got `{kind}`"));
    }
    if !hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return Err(format!(
            "`hex` must be lowercase hex without spaces, got `{hex}`"
        ));
    }
    if hex.len() % 2 != 0 {
        return Err(format!("`hex` has an odd number of digits: `{hex}`"));
    }
    let bytes = (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| format!("bad hex in `{name}`: {e}"))?;
    let error = match obj.get("error") {
        None => None,
        Some(v) => Some(
            v.as_str()
                .map(str::to_owned)
                .ok_or_else(|| format!("`{name}`: `error` must be a string"))?,
        ),
    };
    if kind == "reject" && error.is_none() {
        return Err(format!("`{name}`: reject vectors require an `error` field"));
    }
    if kind == "accept" && error.is_some() {
        return Err(format!("`{name}`: accept vectors must not carry `error`"));
    }
    if family.is_empty() {
        return Err(format!("`{name}`: `family` must be non-empty"));
    }
    Ok(Vector {
        name,
        family,
        kind,
        ty,
        bytes,
        error,
    })
}

#[test]
fn wire_dictionary_numeric_vectors() {
    let parsed: Vec<serde_json::Value> =
        serde_json::from_str(VECTORS_JSON).expect("numeric_vectors.json must be a JSON array");
    let mut failures = Vec::new();
    let mut vectors = Vec::new();
    for value in &parsed {
        match parse_vector(value) {
            Ok(v) => vectors.push(v),
            Err(e) => failures.push(format!("vector parse: {e}")),
        }
    }

    // Every vector name is unique.
    for i in 1..vectors.len() {
        if vectors[..i].iter().any(|v| v.name == vectors[i].name) {
            failures.push(format!("duplicate vector name `{}`", vectors[i].name));
        }
    }

    // Accepts: dispatch through the exhaustive table, assert exact bytes.
    for v in vectors.iter().filter(|v| v.kind == "accept") {
        let Some(&(_, roundtrip)) = TABLE.iter().find(|(ty, _)| *ty == v.ty) else {
            failures.push(format!(
                "`{}` (family `{}`): type `{}` is not in the table",
                v.name, v.family, v.ty
            ));
            continue;
        };
        match roundtrip(&v.bytes) {
            Ok(reencoded) if reencoded == v.bytes => {}
            Ok(reencoded) => failures.push(format!(
                "`{}`: re-encode mismatch: expected {:02x?}, got {:02x?}",
                v.name, v.bytes, reencoded
            )),
            Err(e) => failures.push(format!("`{}`: roundtrip failed: {e}", v.name)),
        }
    }

    // Rejects: the shared classifier must name the recorded class.
    for v in vectors.iter().filter(|v| v.kind == "reject") {
        let Some(&(_, observe)) = REJECT_TABLE.iter().find(|(ty, _)| *ty == v.ty) else {
            failures.push(format!(
                "`{}` (family `{}`): reject type `{}` is not in the reject table",
                v.name, v.family, v.ty
            ));
            continue;
        };
        let Some(expected) = v.error.as_deref().and_then(expected_from_name) else {
            failures.push(format!(
                "`{}` (family `{}`): unknown error class `{:?}`",
                v.name, v.family, v.error
            ));
            continue;
        };
        match observe(&v.bytes) {
            Some(observed) if observed == expected => {}
            Some(observed) => failures.push(format!(
                "`{}` (family `{}`): observed error class {observed:?}, expected {expected:?}",
                v.name, v.family
            )),
            None => failures.push(format!(
                "`{}` (family `{}`): decode unexpectedly succeeded",
                v.name, v.family
            )),
        }
    }

    // Every shared negative case of the classifier must still be covered by
    // a reject vector of the same class (same bytes, same `Expected`).
    for &(case_bytes, case_expected) in typed_error_contract::CASES {
        let covered = vectors.iter().any(|v| {
            v.kind == "reject"
                && v.bytes == case_bytes
                && v.error.as_deref().and_then(expected_from_name) == Some(case_expected)
        });
        if !covered {
            failures.push(format!(
                "shared classifier case {:02x?} ({case_expected:?}) has no reject vector",
                case_bytes
            ));
        }
    }
    // Reference the generic runner so the shared oracle stays linked without
    // running it here; the shared contract tests exercise it for real.
    let _run_shared_cases: fn(&str) = typed_error_contract::assert_cases::<FilterValue>;
    let _ = _run_shared_cases;

    // No table entry without a vector: an unused type fails.
    for (ty, _) in TABLE {
        if !vectors.iter().any(|v| v.kind == "accept" && &v.ty == ty) {
            failures.push(format!("table entry `{ty}` has no accept vector"));
        }
    }
    for (ty, _) in REJECT_TABLE {
        if !vectors.iter().any(|v| v.kind == "reject" && &v.ty == ty) {
            failures.push(format!("reject table entry `{ty}` has no reject vector"));
        }
    }

    assert!(
        failures.is_empty(),
        "vector failures:\n{}",
        failures.join("\n")
    );
}
