//! RV-COLLECTIONS-DA7D2CD3 — decode-time caps on client-keyed alias
//! collections in `BatchRequest` (`queries`, `interner_epochs`,
//! `return_only`, nested `SubBatchOp.batch`). 1000 entries decode; the 1001st
//! entry is rejected as a serde error (wire code `invalid_request`).

use serde::Serialize;

use shamir_collections::TMap;

use crate::batch::{
    BatchLimits, BatchOp, BatchRequest, IndexVisibility, IsolationLevel, QueryEntry,
    RequestDurability, ResultEncoding, SubBatchOp, VisibilityWait,
};
use crate::read::OpSlot;
use crate::wire::codec::{wire_decode, wire_encode};
use crate::wire::CURRENT_QUERY_LANG_VERSION;
use crate::write::InsertOp;
use crate::TableRef;

/// Entry payload for the cap fixtures. The preflight walk only descends into
/// `batch`/`for_each` ops, so a typed cancel op keeps the fixture free of
/// read-side payload types while counting identically.
fn entry() -> QueryEntry {
    QueryEntry {
        op: BatchOp::CancelTx(0),
        return_result: true,
        after: Vec::new(),
        when: None,
        abort_on_skip: false,
    }
}

fn queries_map(n: usize) -> TMap<OpSlot, QueryEntry> {
    (0..n).map(|i| (OpSlot(i as u64), entry())).collect()
}

/// Full `BatchRequest` literal with the given `queries` map.
fn batch_with(queries: TMap<OpSlot, QueryEntry>) -> BatchRequest {
    BatchRequest {
        id: 0,
        name: None,
        transactional: false,
        isolation: None::<IsolationLevel>,
        durability: None::<RequestDurability>,
        index_visibility: None::<IndexVisibility>,
        visibility_wait: None::<VisibilityWait>,
        queries,
        return_all: true,
        return_only: None,
        limits: BatchLimits::default(),
        interner_epochs: shamir_collections::new_map(),
        result_encoding: ResultEncoding::default(),
    }
}

/// Serializes a minimal numeric `BatchRequest` wire map `{0: id, 7: queries}`
/// (plus any extra pairs) with values serialized under the numeric wire
/// branch. Only the pair set is custom; the collection entries are the
/// crate's own DTO values.
struct MinimalBatchWire<'a> {
    id: u64,
    queries: &'a TMap<OpSlot, QueryEntry>,
}

impl Serialize for MinimalBatchWire<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let mut map = serializer.serialize_map(Some(2))?;
        map.serialize_entry(&0u64, &self.id)?;
        map.serialize_entry(&7u64, self.queries)?;
        map.end()
    }
}

fn minimal_batch_bytes(id: u64, queries: &TMap<OpSlot, QueryEntry>) -> Vec<u8> {
    wire_encode(&MinimalBatchWire { id, queries }).expect("numeric batch fixture must encode")
}

fn decode(bytes: &[u8]) -> Result<BatchRequest, String> {
    wire_decode(bytes).map_err(|e| e.to_string())
}

#[test]
fn rv_collections_da7d2cd3_stream_preflight_counts_nested_duplicate_aliases() {
    // Structural raw-wire test: this crate cannot depend on query-builder
    // (query-builder depends on query-types); real builder coverage is in
    // shamir-server's nested_duplicate_preflight_tests module.
    #[derive(Serialize)]
    struct Inner {
        id: u64,
        queries: DupQueries,
    }
    #[derive(Serialize)]
    struct NestedOp {
        batch: Inner,
    }
    #[derive(Serialize)]
    struct Outer {
        id: u64,
        queries: TMap<OpSlot, NestedOp>,
    }
    #[derive(Serialize)]
    struct Request {
        op: &'static str,
        db: &'static str,
        batch: Outer,
    }
    fn wire(count: usize) -> Vec<u8> {
        let mut queries = shamir_collections::new_map();
        queries.insert(
            OpSlot(1),
            NestedOp {
                batch: Inner {
                    id: 0,
                    queries: DupQueries(count),
                },
            },
        );
        rmp_serde::to_vec_named(&Request {
            op: "execute",
            db: "x",
            batch: Outer { id: 0, queries },
        })
        .unwrap()
    }
    let good = wire(BatchLimits::CEILING.max_queries);
    assert!(crate::validate_request_alias_caps(&good).is_ok());
    let bytes = wire(BatchLimits::CEILING.max_queries + 1);
    let error =
        crate::validate_request_alias_caps(&bytes).expect_err("nested 1001 aliases must fail");
    assert!(error.to_string().contains("decode cap"));
    let truncated = &bytes[..bytes.len() - 1];
    let error =
        crate::validate_request_alias_caps(truncated).expect_err("cap must precede final value");
    assert!(
        error.to_string().contains("decode cap"),
        "unexpected truncation error: {error}"
    );
}

#[test]
fn rv_collections_da7d2cd3_stream_preflight_valid_batch_controls() {
    #[derive(Serialize)]
    struct Request<'a> {
        op: &'static str,
        db: &'static str,
        batch: &'a BatchRequest,
    }
    let mut batch = batch_with(queries_map(1));
    batch.interner_epochs = (0..BatchLimits::CEILING.max_queries)
        .map(|i| (format!("r{i}"), i as u64))
        .collect();
    batch.return_only = Some(
        (0..BatchLimits::CEILING.max_queries)
            .map(|i| OpSlot(i as u64))
            .collect(),
    );
    let bytes = rmp_serde::to_vec_named(&Request {
        op: "execute",
        db: "x",
        batch: &batch,
    })
    .unwrap();
    assert!(crate::validate_request_alias_caps(&bytes).is_ok());
    let mut null_batch = batch_with(queries_map(1));
    null_batch.return_only = None;
    let bytes = rmp_serde::to_vec_named(&Request {
        op: "execute",
        db: "x",
        batch: &null_batch,
    })
    .unwrap();
    assert!(crate::validate_request_alias_caps(&bytes).is_ok());

    #[derive(Serialize)]
    struct WireNull<'a> {
        id: u64,
        queries: &'a TMap<OpSlot, QueryEntry>,
        return_only: Option<&'a [OpSlot]>,
    }
    #[derive(Serialize)]
    struct NullRequest<'a> {
        op: &'static str,
        db: &'static str,
        batch: WireNull<'a>,
    }
    let queries = queries_map(1);
    let nil = rmp_serde::to_vec_named(&NullRequest {
        op: "execute",
        db: "x",
        batch: WireNull {
            id: 0,
            queries: &queries,
            return_only: None,
        },
    })
    .unwrap();
    assert!(crate::validate_request_alias_caps(&nil).is_ok());
}

#[test]
fn rv_collections_da7d2cd3_stream_preflight_does_not_cap_arbitrary_record_maps() {
    // Opaque record BIN payloads are not interpreted as alias collections.
    #[derive(Serialize)]
    struct InsertWire {
        insert_into: &'static str,
        records_idmsgpack: Vec<serde_bytes::ByteBuf>,
    }
    #[derive(Serialize)]
    struct QueryWire {
        id: u64,
        queries: TMap<OpSlot, InsertWire>,
    }
    #[derive(Serialize)]
    struct RequestWire {
        op: &'static str,
        query_version: u32,
        db: &'static str,
        batch: QueryWire,
    }
    fn storage_record_with_fields() -> Vec<u8> {
        let mut record = vec![0xde, 0x03, 0xe9]; // map16, 1001 fields
        for field in 1u16..=1001 {
            record.push(0xc4); // BIN key
            if field <= u8::MAX as u16 {
                record.extend_from_slice(&[0x01, field as u8]);
            } else {
                record.extend_from_slice(&[0x02, field as u8, (field >> 8) as u8]);
            }
            rmp::encode::write_uint(&mut record, field as u64).unwrap();
        }
        record
    }

    let record = storage_record_with_fields();
    let insert = InsertOp {
        insert_into: TableRef::new("t"),
        records_idmsgpack: vec![serde_bytes::ByteBuf::from(record.clone())],
        select: None,
        on_conflict: None,
    };
    let insert_bytes = wire_encode(&insert).expect("numeric InsertOp must encode");
    let decoded: InsertOp = wire_decode(&insert_bytes).expect("1001-field row must decode");
    assert_eq!(decoded.records_idmsgpack.len(), 1);
    assert_eq!(decoded.records_idmsgpack[0].as_ref(), record.as_slice());

    let mut queries = shamir_collections::new_map();
    queries.insert(
        OpSlot(1),
        InsertWire {
            insert_into: "t",
            records_idmsgpack: vec![serde_bytes::ByteBuf::from(record)],
        },
    );
    let bytes = rmp_serde::to_vec_named(&RequestWire {
        op: "execute",
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: "x",
        batch: QueryWire { id: 0, queries },
    })
    .unwrap();
    assert!(crate::validate_request_alias_caps(&bytes).is_ok());
}

#[test]
fn rv_collections_da7d2cd3_queries_at_cap_decode() {
    let bytes = minimal_batch_bytes(0, &queries_map(BatchLimits::CEILING.max_queries));
    let req = decode(&bytes).expect("1000 entries must decode");
    assert_eq!(req.queries.len(), BatchLimits::CEILING.max_queries);
}

#[test]
fn rv_collections_da7d2cd3_queries_over_cap_rejected() {
    let bytes = minimal_batch_bytes(0, &queries_map(BatchLimits::CEILING.max_queries + 1));
    let err = decode(&bytes).expect_err("1001 entries must be rejected");
    assert!(err.contains("decode cap"), "unexpected error: {err}");
}

#[test]
fn rv_collections_da7d2cd3_interner_epochs_over_cap_rejected() {
    let mut batch = batch_with(queries_map(1));
    batch.interner_epochs = (0..BatchLimits::CEILING.max_queries + 1)
        .map(|i| (format!("r{i}"), i as u64))
        .collect();
    let bytes = wire_encode(&batch).unwrap();
    let err = decode(&bytes).expect_err("1001 epochs must be rejected");
    assert!(err.contains("decode cap"), "unexpected error: {err}");
}

#[test]
fn rv_collections_da7d2cd3_return_only_over_cap_rejected() {
    let mut batch = batch_with(queries_map(1));
    batch.return_only = Some(
        (0..BatchLimits::CEILING.max_queries + 1)
            .map(|i| OpSlot(i as u64))
            .collect(),
    );
    let bytes = wire_encode(&batch).unwrap();
    let err = decode(&bytes).expect_err("1001 return_only entries must be rejected");
    assert!(err.contains("decode cap"), "unexpected error: {err}");
}

#[test]
fn rv_collections_da7d2cd3_return_only_null_decodes_to_none() {
    let mut batch = batch_with(queries_map(1));
    batch.return_only = None;
    let bytes = wire_encode(&batch).unwrap();
    let req = decode(&bytes).expect("null return_only must decode");
    assert_eq!(req.return_only, None);
}

/// A wire map with `n` entries ALL sharing the same slot key. A `TMap`
/// cannot hold duplicate keys, so this emits them at the serializer level
/// (`collect_map` writes one entry per pair, duplicates included).
struct DupQueries(usize);

impl Serialize for DupQueries {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_map((0..self.0).map(|_| (OpSlot(1), entry())))
    }
}

/// Numeric wire map `{0: id, 7: <duplicate queries>}` in the exact
/// `BatchRequest` member layout.
struct DupKeyBatchWire {
    id: u64,
    queries: DupQueries,
}

impl Serialize for DupKeyBatchWire {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let mut map = serializer.serialize_map(Some(2))?;
        map.serialize_entry(&0u64, &self.id)?;
        map.serialize_entry(&7u64, &self.queries)?;
        map.end()
    }
}

#[test]
fn rv_collections_da7d2cd3_duplicate_keys_over_cap_rejected() {
    // 1001 wire entries ALL sharing the slot: the old distinct-len
    // visitor saw map.len() == 1 and accepted the whole payload.
    let bytes = wire_encode(&DupKeyBatchWire {
        id: 0,
        queries: DupQueries(BatchLimits::CEILING.max_queries + 1),
    })
    .unwrap();
    let err = decode(&bytes).expect_err("1001 duplicate-key entries must be rejected");
    assert!(err.contains("decode cap"), "unexpected error: {err}");
}

#[test]
fn rv_collections_da7d2cd3_nested_batch_capped_before_typed_decode() {
    // Inner values cannot deserialize as QueryEntry (unresolvable op via
    // flatten), so without the pre-decode nested-cap walk the typed
    // SubBatchOp decode would fail on entry 1 with a NON-cap error.
    #[derive(Serialize)]
    struct NestedWireEntry {
        unknown: i64,
    }
    #[derive(Serialize)]
    struct NestedWireBatch {
        id: u64,
        queries: TMap<OpSlot, NestedWireEntry>,
    }
    #[derive(Serialize)]
    struct NestedWireOp {
        batch: NestedWireBatch,
    }
    #[derive(Serialize)]
    struct NestedOuterRequest {
        id: u64,
        queries: TMap<OpSlot, NestedWireOp>,
    }
    let inner: TMap<OpSlot, NestedWireEntry> = (0..BatchLimits::CEILING.max_queries + 1)
        .map(|i| (OpSlot(i as u64), NestedWireEntry { unknown: 1 }))
        .collect();
    let nested = NestedWireBatch {
        id: 0,
        queries: inner,
    };
    let mut outer_queries = shamir_collections::new_map();
    outer_queries.insert(OpSlot(1), NestedWireOp { batch: nested });
    let bytes = rmp_serde::to_vec_named(&NestedOuterRequest {
        id: 0,
        queries: outer_queries,
    })
    .unwrap();
    // The named-buffered decode is the subject: the nested-cap walk must
    // refuse before any typed decoding, so the error is the cap itself.
    let err = rmp_serde::from_slice::<BatchRequest>(&bytes)
        .err()
        .map(|e| e.to_string())
        .expect("nested over-cap batch must fail with the cap error");
    assert!(err.contains("decode cap"), "unexpected error: {err}");
}

#[test]
fn rv_collections_da7d2cd3_nested_sub_batch_over_cap_rejected() {
    let inner = batch_with(queries_map(BatchLimits::CEILING.max_queries + 1));
    let sub = QueryEntry {
        op: BatchOp::Batch(SubBatchOp {
            batch: inner,
            bind: shamir_collections::new_map(),
        }),
        return_result: true,
        after: Vec::new(),
        when: None,
        abort_on_skip: false,
    };
    let mut outer: TMap<OpSlot, QueryEntry> = shamir_collections::new_map();
    outer.insert(OpSlot(1), sub);
    let bytes = minimal_batch_bytes(0, &outer);
    let err = decode(&bytes).expect_err("nested over-cap sub-batch must be rejected");
    assert!(err.contains("decode cap"), "unexpected error: {err}");
}
