use crate::batch::{TransactionInfo, TransactionStatus, VisibilityState};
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
        value: Some(QueryValue::Str("answer".into())),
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
fn query_result_fully_populated_has_exact_numeric_and_named_bytes() {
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
    assert_eq!(wire_decode::<QueryResult>(FULL_NUMERIC).unwrap(), value);

    const FULL_NAMED: &[u8] = &[
        0x8b, 0xa7, b'r', b'e', b'c', b'e', b'i', b'p', b't', 0x86, 0xa5, b't', b'x', b'_', b'i',
        b'd', 0x09, 0xa6, b's', b't', b'a', b't', b'u', b's', 0xa9, b'c', b'o', b'm', b'm', b'i',
        b't', b't', b'e', b'd', 0xb0, b's', b'n', b'a', b'p', b's', b'h', b'o', b't', b'_', b'v',
        b'e', b'r', b's', b'i', b'o', b'n', 0x04, 0xae, b'c', b'o', b'm', b'm', b'i', b't', b'_',
        b'v', b'e', b'r', b's', b'i', b'o', b'n', 0x05, 0xac, b'm', b'a', b't', b'e', b'r', b'i',
        b'a', b'l', b'i', b'z', b'e', b'd', 0xc3, 0xaa, b'v', b'i', b's', b'i', b'b', b'i', b'l',
        b'i', b't', b'y', 0x81, 0xa5, b's', b't', b'a', b't', b'e', 0xa7, b'v', b'i', b's', b'i',
        b'b', b'l', b'e', 0xa7, b'r', b'e', b'c', b'o', b'r', b'd', b's', 0x92, 0x07, 0xa1, b'x',
        0xa5, b's', b't', b'a', b't', b's', 0x84, 0xaa, b'i', b'n', b'd', b'e', b'x', b'_', b'u',
        b's', b'e', b'd', 0xa3, b'i', b'd', b'x', 0xaf, b'r', b'e', b'c', b'o', b'r', b'd', b's',
        b'_', b's', b'c', b'a', b'n', b'n', b'e', b'd', 0x0a, 0xb0, b'r', b'e', b'c', b'o', b'r',
        b'd', b's', b'_', b'r', b'e', b't', b'u', b'r', b'n', b'e', b'd', 0x02, 0xb1, b'e', b'x',
        b'e', b'c', b'u', b't', b'i', b'o', b'n', b'_', b't', b'i', b'm', b'e', b'_', b'u', b's',
        0x03, 0xaa, b'p', b'a', b'g', b'i', b'n', b'a', b't', b'i', b'o', b'n', 0x86, 0xab, b't',
        b'o', b't', b'a', b'l', b'_', b'c', b'o', b'u', b'n', b't', 0x04, 0xab, b't', b'o', b't',
        b'a', b'l', b'_', b'p', b'a', b'g', b'e', b's', 0x01, 0xac, b'c', b'u', b'r', b'r', b'e',
        b'n', b't', b'_', b'p', b'a', b'g', b'e', 0x01, 0xa9, b'p', b'a', b'g', b'e', b'_', b's',
        b'i', b'z', b'e', 0x02, 0xa8, b'h', b'a', b's', b'_', b'n', b'e', b'x', b't', 0xc3, 0xa8,
        b'h', b'a', b's', b'_', b'p', b'r', b'e', b'v', 0xc2, 0xa5, b'v', b'a', b'l', b'u', b'e',
        0xa6, b'a', b'n', b's', b'w', b'e', b'r', 0xa7, b'e', b'x', b'p', b'l', b'a', b'i', b'n',
        0x83, 0xa9, b'p', b'l', b'a', b'n', b'_', b't', b'y', b'p', b'e', 0xa9, b'I', b'n', b'd',
        b'e', b'x', b'S', b'c', b'a', b'n', 0xaa, b'i', b'n', b'd', b'e', b'x', b'_', b'u', b's',
        b'e', b'd', 0xa2, b'i', b'3', 0xae, b'e', b's', b't', b'i', b'm', b'a', b't', b'e', b'd',
        b'_', b'r', b'o', b'w', b's', 0x0b, 0xa7, b's', b'k', b'i', b'p', b'p', b'e', b'd', 0xc3,
        0xa8, b'v', b'e', b'r', b's', b'i', b'o', b'n', b's', 0x92, 0x03, 0x04, 0xaf, b'c', b'o',
        b'r', b'r', b'u', b'p', b't', b'_', b'r', b'e', b'c', b'o', b'r', b'd', b's', 0x91, 0x82,
        0xa5, b't', b'a', b'b', b'l', b'e', 0xa1, b't', 0xa2, b'i', b'd', 0xb0, 0x31, 0x31, 0x31,
        0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0xa5, b'o',
        b'p', b'_', b'i', b'd', 0xb0, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31,
        0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0xaa, b'd', b'd', b'l', b'_', b's', b't', b'a', b't',
        b'u', b's', 0x81, 0xa9, b's', b'u', b'c', b'c', b'e', b'e', b'd', b'e', b'd', 0x81, 0xac,
        b'c', b'o', b'm', b'p', b'l', b'e', b't', b'e', b'd', b'_', b'a', b't', 0x07,
    ];
    assert_eq!(rmp_serde::to_vec_named(&value).unwrap(), FULL_NAMED);
    assert_eq!(
        rmp_serde::from_slice::<QueryResult>(FULL_NAMED).unwrap(),
        value
    );
}

#[test]
fn query_result_named_bytes_are_not_numeric_bytes() {
    let value = populated();
    let named = rmp_serde::to_vec_named(&value).unwrap();
    assert!(wire_decode::<QueryResult>(&named).is_err());
    let numeric = wire_encode(&value).unwrap();
    assert!(rmp_serde::from_slice::<QueryResult>(&numeric).is_err());
}
