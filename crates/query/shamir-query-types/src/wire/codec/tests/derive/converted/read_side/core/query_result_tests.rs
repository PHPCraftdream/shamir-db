use crate::batch::{TransactionInfo, TransactionStatus, VisibilityState};
use crate::ops::write::operand::DVal;
use crate::read::query_result::{QueryResultValue, QueryResultValueKind};
use crate::read::{
    CorruptRecordRef, ExplainPlan, PaginationInfo, PlanType, QueryRecord, QueryResult, QueryStats,
};
use crate::wire::codec::{wire_decode, wire_encode};
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::QueryValue;

fn id16() -> RecordId {
    RecordId::try_from_bytes(&[0; 16]).unwrap()
}

fn populated() -> QueryResult {
    let id = id16();
    QueryResult {
        receipt: Some(TransactionInfo {
            tx_id: 9,
            status: TransactionStatus::Committed,
            reason: None,
            abort_code: None,
            error: None,
            snapshot_version: Some(4),
            commit_version: Some(5),
            materialized: true,
            visibility: Some(VisibilityState::Visible),
        }),
        records: vec![
            QueryRecord::Direct(QueryValue::Int(7)),
            QueryRecord::Direct(QueryValue::Str("x".into())),
        ],
        stats: Some(QueryStats {
            index_used: Some("idx".into()),
            records_scanned: 10,
            records_returned: 2,
            execution_time_us: 3,
        }),
        pagination: Some(PaginationInfo {
            total_count: Some(4),
            total_pages: Some(1),
            current_page: Some(1),
            page_size: Some(2),
            has_next: true,
            has_prev: false,
        }),
        value: Some(QueryResultValue::Call(DVal::String("answer".into()))),
        explain: Some(ExplainPlan {
            plan_type: PlanType::IndexScan,
            index_used: Some("i3".into()),
            estimated_rows: Some(11),
        }),
        skipped: true,
        versions: Some(vec![3, 4]),
        corrupt_records: vec![CorruptRecordRef {
            table: "t".into(),
            id,
        }],
        op_id: Some(id),
        ddl_status: Some(crate::read::DdlOpState::Succeeded { completed_at: 7 }),
    }
}

#[test]
fn query_result_empty_and_rows_have_exact_numeric_and_named_bytes() {
    let empty = QueryResult::default();
    const EMPTY_NUMERIC: &[u8] = &[0x81, 0x01, 0x90];
    const EMPTY_NAMED: &[u8] = &[0x81, 0xa7, b'r', b'e', b'c', b'o', b'r', b'd', b's', 0x90];
    assert_eq!(wire_encode(&empty).unwrap(), EMPTY_NUMERIC);
    assert_eq!(wire_decode::<QueryResult>(EMPTY_NUMERIC).unwrap(), empty);
    assert_eq!(rmp_serde::to_vec_named(&empty).unwrap(), EMPTY_NAMED);
    assert_eq!(
        rmp_serde::from_slice::<QueryResult>(EMPTY_NAMED).unwrap(),
        empty
    );

    let rows = QueryResult {
        records: vec![
            QueryRecord::Direct(QueryValue::Int(7)),
            QueryRecord::Direct(QueryValue::Str("x".into())),
        ],
        ..QueryResult::default()
    };
    const ROWS_NUMERIC: &[u8] = &[0x81, 0x01, 0x92, 0x07, 0xa1, b'x'];
    const ROWS_NAMED: &[u8] = &[
        0x81, 0xa7, b'r', b'e', b'c', b'o', b'r', b'd', b's', 0x92, 0x07, 0xa1, b'x',
    ];
    assert_eq!(wire_encode(&rows).unwrap(), ROWS_NUMERIC);
    assert_eq!(wire_decode::<QueryResult>(ROWS_NUMERIC).unwrap(), rows);
    assert_eq!(rmp_serde::to_vec_named(&rows).unwrap(), ROWS_NAMED);
    assert_eq!(
        rmp_serde::from_slice::<QueryResult>(ROWS_NAMED).unwrap(),
        rows
    );
}

#[test]
fn query_result_fully_populated_has_exact_numeric_bytes() {
    let value = populated();
    const FULL_NUMERIC: &[u8] = &[
        0x8b, 0x00, 0x86, 0x00, 0x09, 0x01, 0xa9, b'c', b'o', b'm', b'm', b'i', b't', b't', b'e',
        b'd', 0x05, 0x04, 0x06, 0x05, 0x07, 0xc3, 0x08, 0x00, 0x01, 0x92, 0x07, 0xa1, b'x', 0x02,
        0x84, 0x00, 0xa3, b'i', b'd', b'x', 0x01, 0x0a, 0x02, 0x02, 0x03, 0x03, 0x03, 0x86, 0x00,
        0x04, 0x01, 0x01, 0x02, 0x01, 0x03, 0x02, 0x04, 0xc3, 0x05, 0xc2, 0x04, 0xa6, b'a', b'n',
        b's', b'w', b'e', b'r', 0x05, 0x83, 0x00, 0x03, 0x01, 0xa2, b'i', b'3', 0x02, 0x0b, 0x06,
        0xc3, 0x07, 0x92, 0x03, 0x04, 0x08, 0x91, 0x82, 0x00, 0xa1, b't', 0x01, 0xb0, 0x31, 0x31,
        0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0x09,
        0xb0, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31,
        0x31, 0x31, 0x0a, 0x81, 0x01, 0x81, 0x00, 0x07,
    ];
    assert_eq!(wire_encode(&value).unwrap(), FULL_NUMERIC);
    let mut decoded = wire_decode::<QueryResult>(FULL_NUMERIC).unwrap();
    decoded.resolve_value(QueryResultValueKind::Call).unwrap();
    assert_eq!(decoded, value);
    assert!(rmp_serde::to_vec_named(&value).is_err());
}

#[test]
fn tmp_print_hex() {
    let f1 = crate::read::FieldId::new(1).unwrap();
    let f7 = crate::read::FieldId::new(7).unwrap();
    let mut map = shamir_types::types::common::TMap::default();
    map.insert(f1, DVal::Int(7));
    let cases: Vec<(&str, QueryResult)> = vec![
        (
            "int7",
            QueryResult::with_value(QueryResultValue::Call(DVal::Int(7))),
        ),
        (
            "map",
            QueryResult::with_value(QueryResultValue::Call(DVal::Map(map))),
        ),
        (
            "reflective",
            QueryResult::with_value(QueryResultValue::Call(DVal::ReflectiveKey {
                scope: 300,
                field: f7,
            })),
        ),
    ];
    for (name, value) in cases {
        let hex = wire_encode(&value)
            .map(|bytes| bytes.iter().map(|b| format!("{b:02x}")).collect::<String>())
            .unwrap();
        let mut decoded = wire_decode::<QueryResult>(&wire_encode(&value).unwrap()).unwrap();
        let resolved = decoded.resolve_value(QueryResultValueKind::Call).is_ok();
        println!("TMP {name} {hex} resolve_ok={resolved}");
    }
}

#[test]
fn query_result_value_resolution_is_request_directed() {
    let absent = QueryResult::default();
    let absent_decoded = wire_decode::<QueryResult>(&wire_encode(&absent).unwrap()).unwrap();
    assert_eq!(absent_decoded.value, None);

    let present_nil = QueryResult::with_value(QueryResultValue::Call(DVal::Null));
    let encoded_nil = wire_encode(&present_nil).unwrap();
    let mut decoded_nil = wire_decode::<QueryResult>(&encoded_nil).unwrap();
    assert_eq!(
        decoded_nil.value,
        Some(QueryResultValue::Unresolved(rmpv::Value::Nil))
    );
    decoded_nil
        .resolve_value(QueryResultValueKind::Call)
        .unwrap();
    assert_eq!(decoded_nil.value, Some(QueryResultValue::Call(DVal::Null)));

    let mut unresolved = QueryResult::with_value(QueryResultValue::Unresolved(
        rmpv::Value::String("answer".into()),
    ));
    let original = unresolved.clone();
    assert!(wire_encode(&unresolved).is_err());
    assert!(unresolved
        .resolve_value(QueryResultValueKind::Grant)
        .is_err());
    assert_eq!(unresolved, original);

    let mut typed_call =
        QueryResult::with_value(QueryResultValue::Call(DVal::String("answer".into())));
    assert!(typed_call
        .resolve_value(QueryResultValueKind::Grant)
        .is_err());
}
