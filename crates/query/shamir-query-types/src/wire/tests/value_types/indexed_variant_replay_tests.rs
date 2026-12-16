//! Variant capture/replay and indexed production DTO fixture tests.

use crate::admin::{CreateIndexOp, CreateTableOp};
use crate::batch::{BatchLimits, BatchOp, BatchRequest, BatchResponse, QueryEntry, ResultEncoding};
use crate::filter::{FieldId, Filter, FilterValue, IdPath};
use crate::read::ReadQuery;
use crate::wire::codec::{wire_decode, wire_encode};
use crate::wire::db_message::{DbRequest, DbResponse};
use serde::{Serialize, Serializer};
use shamir_collections::TMap;

fn id_path(value: u64) -> crate::read::IdPath {
    crate::read::IdPath::new(vec![field_id(value)]).unwrap()
}

fn field_id(value: u64) -> crate::read::FieldId {
    crate::read::FieldId::new(value).unwrap()
}

fn encode<T: Serialize>(value: &T) -> Vec<u8> {
    wire_encode(value).expect("numeric wire encode")
}
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
fn fixture() -> serde_json::Value {
    serde_json::from_str(include_str!(
        "../../../../test-vectors/wire-dict-spike.json"
    ))
    .unwrap()
}

// Declaration order fixes the variant ids the CI fixture pins: do not reorder.
#[derive(Serialize)]
enum VariantOracle {
    Unit,
    Payload(String),
}
#[derive(Serialize)]
enum Shape {
    Unit,
    Tuple(u8, Vec<u8>),
    Struct {
        first: &'static str,
        #[serde(skip_serializing_if = "Option::is_none")]
        skipped: Option<u8>,
        nested: Vec<u8>,
    },
}
#[derive(Serialize)]
struct Inner {
    value: u8,
}
#[derive(Serialize)]
enum Nested {
    // Two fields: a one-field tuple variant is a newtype variant and is not captured.
    Tuple(Inner, u8),
}

#[test]
fn unit_variant_matches_its_ci_fixture_bytes() {
    let oracle = fixture();
    assert_eq!(
        Some(hex(&encode(&Shape::Unit)).as_str()),
        oracle["generated_oracles"]["synthetic_unit_variant"].as_str()
    );
    assert_eq!(
        Some(hex(&encode(&VariantOracle::Unit)).as_str()),
        oracle["generated_oracles"]["unit_variant_map"].as_str()
    );
}

#[test]
fn newtype_variant_matches_its_ci_fixture_bytes() {
    let oracle = fixture();
    assert_eq!(
        Some(hex(&encode(&VariantOracle::Payload("x".into()))).as_str()),
        oracle["generated_oracles"]["newtype_variant_map"].as_str()
    );
}

#[test]
fn tuple_variant_matches_its_ci_fixture_bytes() {
    let oracle = fixture();
    assert_eq!(
        Some(hex(&encode(&Shape::Tuple(5, vec![6, 7]))).as_str()),
        oracle["generated_oracles"]["synthetic_tuple_variant"].as_str()
    );
}

#[test]
fn struct_variant_matches_its_ci_fixture_bytes() {
    let oracle = fixture();
    assert_eq!(
        Some(
            hex(&encode(&Shape::Struct {
                first: "a",
                skipped: None,
                nested: vec![9],
            }))
            .as_str()
        ),
        oracle["generated_oracles"]["synthetic_struct_variant_skip_gap"].as_str()
    );
}

#[test]
fn tuple_variant_replay_recursively_indexes_nested_structs() {
    assert_eq!(
        encode(&Nested::Tuple(Inner { value: 9 }, 7)),
        [0x81, 0x00, 0x92, 0x81, 0x00, 0x09, 0x07]
    );
}

struct HumanReadableProbe;
impl Serialize for HumanReadableProbe {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let human_readable = serializer.is_human_readable();
        serializer.serialize_bool(human_readable)
    }
}

#[test]
fn adapter_forwards_rmp_serde_non_human_readable_probe() {
    assert_eq!(encode(&HumanReadableProbe), [0xc2]);
}

#[test]
fn execute_and_batch_production_dtos_match_ci_fixture_bytes() {
    let mut queries = TMap::default();
    queries.insert(
        crate::read::OpSlot(0),
        QueryEntry {
            op: BatchOp::Read(ReadQuery {
                r#where: Some(Filter::Eq {
                    field: crate::read::FieldTarget::Source(
                        IdPath::new(vec![FieldId::new(2).unwrap()]).unwrap(),
                    ),
                    value: FilterValue::String("active".into()),
                }),
                ..ReadQuery::new("events")
            }),
            return_result: true,
            after: Vec::new(),
            when: None,
            abort_on_skip: false,
        },
    );
    queries.insert(
        crate::read::OpSlot(1),
        QueryEntry {
            op: BatchOp::CreateTable(CreateTableOp {
                create_table: "events".into(),
                repo: "main".into(),
                if_not_exists: true,
                retention: None,
                schema: None,
            }),
            return_result: true,
            after: Vec::new(),
            when: None,
            abort_on_skip: false,
        },
    );
    queries.insert(
        crate::read::OpSlot(2),
        QueryEntry {
            op: BatchOp::CreateIndex(CreateIndexOp {
                create_index: "idx_events_status".into(),
                table: "events".into(),
                fields: vec![id_path(1)],
                unique: true,
                sorted: false,
                repo: "main".into(),
                index_type: None,
                fts_tokenizer: None,
                fts_language: None,
                functional_op: None,
                functional_args: None,
                vector_dim: None,
                vector_metric: None,
                vector_quantization: None,
                include: Vec::new(),
                if_not_exists: false,
            }),
            return_result: true,
            after: Vec::new(),
            when: None,
            abort_on_skip: false,
        },
    );
    let execute = DbRequest::Execute {
        query_version: 4,
        db: "app".into(),
        batch: BatchRequest {
            id: 0,
            name: None,
            transactional: false,
            isolation: None,
            durability: None,
            index_visibility: None,
            visibility_wait: None,
            queries,
            return_all: true,
            return_only: None,
            limits: BatchLimits::default(),
            interner_epochs: TMap::default(),
            result_encoding: ResultEncoding::Name,
        },
    };
    let batch = DbResponse::Batch {
        response: BatchResponse {
            id: 0,
            results: TMap::default(),
            execution_plan: Vec::new(),
            edge_provenance: TMap::default(),
            execution_time_us: 0,
            transaction: None,
            interner_delta: TMap::default(),
        },
    };
    let batch_bytes = wire_encode(&batch).expect("numeric batch response encodes");
    assert!(
        wire_decode::<DbResponse>(&batch_bytes).is_ok(),
        "the numeric batch response decodes through its own decoder"
    );
    let oracle = fixture()["production_dto_probes"].clone();
    let execute_legacy = oracle["db_request_execute_nested_filter_create_table_index"]
        ["encoded_hex"]
        .as_str()
        .expect("legacy CI fixture bytes");
    let legacy_bytes: Vec<u8> = execute_legacy
        .as_bytes()
        .chunks_exact(2)
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
        .collect();
    assert_eq!(
        rmp_serde::to_vec_named(&execute).unwrap(),
        legacy_bytes,
        "the fixture must still describe this legacy named Execute DTO"
    );
    assert!(
        wire_decode::<DbRequest>(&legacy_bytes).is_err(),
        "the old named Select/BatchOp fixture is refused by the numeric decoder"
    );
    // Independent hand-derived minimal numeric oracle: Ping is unit variant
    // 0, represented by its bare root id. This keeps a production-root byte
    // check independent of the serializer while the legacy Execute fixture
    // remains an explicit refusal probe.
    assert_eq!(wire_encode(&DbRequest::Ping).unwrap(), [0x00]);
    let batch = DbResponse::Batch {
        response: BatchResponse {
            id: 0,
            results: TMap::default(),
            execution_plan: Vec::new(),
            edge_provenance: TMap::default(),
            execution_time_us: 0,
            transaction: None,
            interner_delta: TMap::default(),
        },
    };
    let batch_bytes = wire_encode(&batch).expect("numeric Batch response");
    assert_eq!(
        batch_bytes,
        [0x81, 0x03, 0x81, 0x00, 0x84, 0x00, 0x00, 0x01, 0x80, 0x02, 0x90, 0x04, 0x00],
        "minimal Batch response numeric frame, derived from field-id-wire.md §A row 14"
    );
}
