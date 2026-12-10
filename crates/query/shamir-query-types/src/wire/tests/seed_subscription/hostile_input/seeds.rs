//! Seed collection for the hostile lane: the shared vector JSON
//! (`numeric_vectors.json`, read at test time through the same include
//! mechanism as the existing vector test) plus frames built by the crate's
//! own public encoders. No hand-typed hex anywhere.
//!
//! ROUTING: every shared vector and every encoder seed carries its declared
//! family/type and codec, and is decoded ONLY through the matching
//! entrypoint: `DbRequest` frames through the production
//! `decode_db_request`, numeric `DbResponse` frames through the numeric
//! `wire_decode`, named response frames through `rmp_serde::from_slice`.
//! There is no cross-routing and no codec retry.
use shamir_collections::new_map;
use shamir_types::types::value::QueryValue;

use crate::admin::DropDbOp;
use crate::batch::{BatchOp, BatchRequest, BatchResponse, QueryEntry};
use crate::wire::codec::wire_encode;
use crate::wire::{DbRequest, DbResponse};

pub(crate) const VECTORS_JSON: &str =
    include_str!("../../wire_dictionary/vectors/numeric_vectors.json");

/// Which codec a seed's bytes were produced by (and must be decoded by).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Codec {
    Numeric,
    Named,
}

/// Which root type a seed targets.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum RootTy {
    Request,
    Response,
}

/// One parsed root-family entry of the shared vector fixture.
pub(crate) struct RootVector {
    pub name: String,
    pub kind: String,
    pub ty: String,
    pub bytes: Vec<u8>,
    pub nil_form: bool,
    pub variant: Option<String>,
}

/// A seed frame for the mutation generators, with its declared codec/root.
pub(crate) struct Seed {
    pub name: String,
    pub bytes: Vec<u8>,
    pub codec: Codec,
    pub root: RootTy,
}

/// An encoder-built seed that also carries the serde_json snapshot of the
/// ORIGINAL typed value: the full-value round-trip oracle (the roots carry
/// no `PartialEq`, so value identity is proven via the JSON snapshot plus
/// the canonical-byte check).
pub(crate) struct TypedSeed {
    pub seed: Seed,
    pub json: serde_json::Value,
}

fn hex_to_bytes(name: &str, hex: &str) -> Vec<u8> {
    (0..hex.len())
        .step_by(2)
        .map(|i| {
            u8::from_str_radix(&hex[i..i + 2], 16)
                .unwrap_or_else(|e| panic!("vector `{name}`: bad hex: {e}"))
        })
        .collect()
}

/// Every `family == "root"` entry of the shared fixture.
pub(crate) fn root_vectors() -> Vec<RootVector> {
    let parsed: Vec<serde_json::Value> =
        serde_json::from_str(VECTORS_JSON).expect("numeric_vectors.json must be a JSON array");
    parsed
        .into_iter()
        .filter(|v| v["family"] == "root")
        .map(|v| {
            let name = v["name"].as_str().expect("vector name").to_owned();
            let hex = v["hex"].as_str().expect("vector hex");
            RootVector {
                bytes: hex_to_bytes(&name, hex),
                name,
                kind: v["kind"].as_str().expect("vector kind").to_owned(),
                ty: v["type"].as_str().expect("vector type").to_owned(),
                nil_form: v["nilForm"].as_bool().unwrap_or(false),
                variant: v["variant"].as_str().map(str::to_owned),
            }
        })
        .collect()
}

fn vector_root_ty(vector: &RootVector) -> RootTy {
    match vector.ty.as_str() {
        "DbRequest" => RootTy::Request,
        "DbResponse" => RootTy::Response,
        other => panic!("unexpected root vector type `{other}`"),
    }
}

/// Root-family accept vectors (canonical, non-nil form) as mutation seeds,
/// routed by their DECLARED `type`: every fixture vector is numeric, so
/// each seed carries [`Codec::Numeric`] and the root type from `type`.
pub(crate) fn accept_seeds() -> Vec<Seed> {
    root_vectors()
        .into_iter()
        .filter(|v| v.kind == "accept" && !v.nil_form)
        .map(|v| Seed {
            root: vector_root_ty(&v),
            codec: Codec::Numeric,
            name: v.name,
            bytes: v.bytes,
        })
        .collect()
}

/// Root-family reject vectors (typed; routed by `type` in the tests).
pub(crate) fn reject_vectors() -> Vec<RootVector> {
    root_vectors()
        .into_iter()
        .filter(|v| v.kind == "reject")
        .collect()
}

/// Build a [`TypedSeed`] from a typed sample through one codec.
fn typed_seed<T: serde::Serialize>(name: &str, value: &T, codec: Codec, root: RootTy) -> TypedSeed {
    let bytes = match codec {
        Codec::Numeric => wire_encode(value).expect("numeric encode"),
        Codec::Named => rmp_serde::to_vec_named(value).expect("named encode"),
    };
    TypedSeed {
        seed: Seed {
            name: name.to_owned(),
            bytes,
            codec,
            root,
        },
        json: serde_json::to_value(value).expect("json snapshot"),
    }
}

/// The `DbRequest::WaitForVisibility` sample with a nested
/// `VisibilityWait::Bounded` payload (nested request value, no `BatchOp`:
/// the JSON snapshot oracle stays available).
fn wait_for_visibility() -> DbRequest {
    DbRequest::WaitForVisibility {
        query_version: 1,
        db: "db0".to_owned(),
        repo: "main".to_owned(),
        version: 42,
        visibility_wait: crate::batch::VisibilityWait::Bounded { timeout_ms: 250 },
    }
}

/// The `DbResponse::Batch` sample with a nested `BatchResponse` carrying a
/// nested list (`execution_plan: Vec<Vec<String>>`) and a nested struct
/// (`TransactionInfo`); `results` stays empty so no `QueryRecord` (whose
/// byte payloads serde_json cannot capture) enters the JSON oracle.
fn nested_batch_response() -> DbResponse {
    DbResponse::Batch {
        response: BatchResponse {
            id: QueryValue::Null,
            results: new_map(),
            execution_plan: vec![
                vec!["users".to_owned(), "orders".to_owned()],
                vec!["stats".to_owned()],
            ],
            edge_provenance: new_map(),
            execution_time_us: 1_234,
            transaction: Some(crate::batch::TransactionInfo::committed(7, 100, 101, true)),
            interner_delta: new_map(),
        },
    }
}

/// Frames built by the crate's NUMERIC public encoder (`wire_encode`),
/// including non-unit NESTED samples (request nested value; response nested
/// list/structs).
pub(crate) fn encoder_seeds_numeric() -> Vec<TypedSeed> {
    vec![
        typed_seed(
            "encoder/numeric/DbRequest::Ping",
            &DbRequest::Ping,
            Codec::Numeric,
            RootTy::Request,
        ),
        typed_seed(
            "encoder/numeric/DbRequest::Status",
            &DbRequest::Status,
            Codec::Numeric,
            RootTy::Request,
        ),
        typed_seed(
            "encoder/numeric/DbRequest::WaitForVisibility/nested",
            &wait_for_visibility(),
            Codec::Numeric,
            RootTy::Request,
        ),
        typed_seed(
            "encoder/numeric/DbResponse::Pong",
            &DbResponse::Pong,
            Codec::Numeric,
            RootTy::Response,
        ),
        typed_seed(
            "encoder/numeric/DbResponse::Batch/nested",
            &nested_batch_response(),
            Codec::Numeric,
            RootTy::Response,
        ),
    ]
}

/// Frames built by the crate's NAMED form encoder (`rmp_serde::to_vec_named`),
/// including the same non-unit NESTED samples.
pub(crate) fn encoder_seeds_named() -> Vec<TypedSeed> {
    vec![
        typed_seed(
            "encoder/named/DbRequest::Ping",
            &DbRequest::Ping,
            Codec::Named,
            RootTy::Request,
        ),
        typed_seed(
            "encoder/named/DbRequest::Status",
            &DbRequest::Status,
            Codec::Named,
            RootTy::Request,
        ),
        typed_seed(
            "encoder/named/DbRequest::WaitForVisibility/nested",
            &wait_for_visibility(),
            Codec::Named,
            RootTy::Request,
        ),
        typed_seed(
            "encoder/named/DbResponse::Pong",
            &DbResponse::Pong,
            Codec::Named,
            RootTy::Response,
        ),
        typed_seed(
            "encoder/named/DbResponse::Batch/nested",
            &nested_batch_response(),
            Codec::Named,
            RootTy::Response,
        ),
    ]
}

/// A valid `DbRequest::Execute` carrying `n` VALID `queries` entries (real
/// `QueryEntry` maps, real `BatchRequest.id`), used at and one above the
/// documented alias cap. Frames are produced by `wire_encode` — never
/// hand-typed.
pub(crate) fn valid_execute(n_queries: usize) -> DbRequest {
    let op = BatchOp::DropDb(DropDbOp {
        drop_db: "scratch".to_owned(),
        hmac: None,
        cascade: false,
        if_exists: false,
    });
    let mut queries = new_map();
    for i in 0..n_queries {
        queries.insert(
            format!("k{i}"),
            QueryEntry {
                op: op.clone(),
                return_result: true,
                after: Vec::new(),
                when: None,
                abort_on_skip: false,
            },
        );
    }
    DbRequest::Execute {
        query_version: 0,
        db: "db0".to_owned(),
        batch: BatchRequest {
            id: QueryValue::Null,
            name: None,
            transactional: false,
            isolation: None,
            durability: None,
            index_visibility: None,
            visibility_wait: None,
            queries,
            return_all: true,
            return_only: None,
            limits: crate::batch::BatchLimits::default(),
            interner_epochs: new_map(),
            result_encoding: crate::batch::ResultEncoding::Name,
        },
    }
}

/// Deep response frames: `depth` nested `fixarray` levels wrapped around the
/// terminal `QueryValue::Null` of the numeric `DbResponse::Batch` sample
/// (its `BatchResponse.id` field value). Generated by REPETITION from the
/// valid encoder-built frame: the frame is split exactly after the `id`
/// field key (located as the FIRST occurrence of the encoded `id`-key +
/// null marker pattern — `id` is the first payload field) and the nesting
/// chain is spliced in place of the null value. Numeric and named forms are
/// handled separately (named keys are strings).
pub(crate) fn deep_response_frames(codec: Codec, depth: usize) -> Vec<Vec<u8>> {
    let response = nested_batch_response();
    let frame = match codec {
        Codec::Numeric => wire_encode(&response).expect("numeric encode"),
        Codec::Named => rmp_serde::to_vec_named(&response).expect("named encode"),
    };
    let needle: &[u8] = match codec {
        // Numeric: field id 0 (`id`) as fixint key, then the null value.
        Codec::Numeric => &[0x00, 0xc0],
        // Named: fixstr key "id", then the null value.
        Codec::Named => &[0xa2, b'i', b'd', 0xc0],
    };
    // The `id` field is the FIRST payload field of `BatchResponse`, so the
    // FIRST occurrence of the key+null pattern is the terminal `id: null`
    // value to replace (later coincidental matches are irrelevant).
    let hit = frame
        .windows(needle.len())
        .position(|w| w == needle)
        .expect("`deep-response seed`: the terminal `id: null` pattern must be present");
    let value_at = hit + needle.len() - 1;
    let mut deep = Vec::with_capacity(frame.len() + depth);
    deep.extend_from_slice(&frame[..value_at]);
    deep.extend(std::iter::repeat_n(0x91, depth)); // fixarray(1) chain
    deep.push(0xc0); // terminal QueryValue::Null
    deep.extend_from_slice(&frame[value_at + 1..]);
    vec![deep]
}

/// The declaration-order root variant id of `DbRequest::Execute`, from the
/// crate's own id table (snapshot-tested against the wire dictionary).
pub(crate) fn execute_variant_byte() -> u8 {
    crate::wire::preflight::numeric_caps::IDS.db_request_execute as u8
}
