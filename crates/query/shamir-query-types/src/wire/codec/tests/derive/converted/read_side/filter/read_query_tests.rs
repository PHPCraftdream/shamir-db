use crate::read::filter::{Cond, Filter, FilterValue};
use crate::read::{
    AggFunc, AggregateField, At, NullsOrder, OrderByItem, OrderDirection, Pagination, ReadQuery,
    Select, SelectItem, Temporal,
};
use crate::wire::codec::tests::derive::typed_error_contract::{self, Expected};
use crate::wire::codec::{wire_decode, wire_encode, StrictIdsError};
use crate::TableRef;

fn nested_query() -> ReadQuery {
    let condition = Filter::IsNull {
        field: vec!["active".into()],
    };
    let predicate = Filter::Eq {
        field: vec!["status".into()],
        value: FilterValue::Cond {
            cond: Box::new(Cond::new(
                condition,
                FilterValue::String("ready".into()),
                FilterValue::Null,
            )),
        },
    };
    ReadQuery {
        from: "users".into(),
        select: Select::all(),
        r#where: Some(predicate),
        group_by: None,
        order_by: None,
        pagination: crate::read::Pagination::None,
        count_total: false,
        temporal: crate::read::Temporal::Latest,
        with_version: false,
        explain: false,
    }
}

#[test]
fn read_query_nested_filter_cond_has_exact_numeric_and_named_bytes() {
    let value = nested_query();
    // ReadQuery fields 0=from, 1=select, 2=where. The nested condition is
    // Filter -> FilterValue::Cond -> Cond -> Filter, with every map expanded.
    const NUMERIC: &[u8] = &[
        0x83, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x01, 0x82, 0x00, 0x91, 0x00, 0x01, 0xc2,
        0x02, 0x81, 0x00, 0x82, 0x00, 0x91, 0xa6, b's', b't', b'a', b't', b'u', b's', 0x01, 0x81,
        0x0b, 0x81, 0x00, 0x83, 0x00, 0x81, 0x09, 0x81, 0x00, 0x91, 0xa6, b'a', b'c', b't', b'i',
        b'v', b'e', 0x01, 0x81, 0x05, 0xa5, b'r', b'e', b'a', b'd', b'y', 0x02, 0x00,
    ];
    const NAMED: &[u8] = &[
        0x83, 0xa4, b'f', b'r', b'o', b'm', 0xa5, b'u', b's', b'e', b'r', b's', 0xa6, b's', b'e',
        b'l', b'e', b'c', b't', 0x82, 0xa5, b'i', b't', b'e', b'm', b's', 0x91, 0x81, 0xa4, b't',
        b'y', b'p', b'e', 0xa3, b'a', b'l', b'l', 0xa8, b'd', b'i', b's', b't', b'i', b'n', b'c',
        b't', 0xc2, 0xa5, b'w', b'h', b'e', b'r', b'e', 0x83, 0xa2, b'o', b'p', 0xa2, b'e', b'q',
        0xa5, b'f', b'i', b'e', b'l', b'd', 0x91, 0xa6, b's', b't', b'a', b't', b'u', b's', 0xa5,
        b'v', b'a', b'l', b'u', b'e', 0x81, 0xa5, b'$', b'c', b'o', b'n', b'd', 0x83, 0xa2, b'i',
        b'f', 0x82, 0xa2, b'o', b'p', 0xa7, b'i', b's', b'_', b'n', b'u', b'l', b'l', 0xa5, b'f',
        b'i', b'e', b'l', b'd', 0x91, 0xa6, b'a', b'c', b't', b'i', b'v', b'e', 0xa4, b't', b'h',
        b'e', b'n', 0xa5, b'r', b'e', b'a', b'd', b'y', 0xa4, b'e', b'l', b's', b'e', 0xc0,
    ];

    assert_eq!(wire_encode(&value).unwrap(), NUMERIC);
    assert_eq!(wire_decode::<ReadQuery>(NUMERIC).unwrap(), value);
    let named = rmp_serde::to_vec_named(&value).unwrap();
    assert_eq!(named, NAMED);
    assert_eq!(rmp_serde::from_slice::<ReadQuery>(NAMED).unwrap(), value);
    assert!(!crate::wire::codec::is_wire_mode());
}

fn smallest_query() -> ReadQuery {
    ReadQuery::new("users")
}

const SMALLEST_NUMERIC: &[u8] = &[
    0x82, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x01, 0x82, 0x00, 0x91, 0x00, 0x01, 0xc2,
];
const SMALLEST_NAMED: &[u8] = &[
    0x82, 0xa4, b'f', b'r', b'o', b'm', 0xa5, b'u', b's', b'e', b'r', b's', 0xa6, b's', b'e', b'l',
    b'e', b'c', b't', 0x82, 0xa5, b'i', b't', b'e', b'm', b's', 0x91, 0x81, 0xa4, b't', b'y', b'p',
    b'e', 0xa3, b'a', b'l', b'l', 0xa8, b'd', b'i', b's', b't', b'i', b'n', b'c', b't', 0xc2,
];

fn populated_query() -> ReadQuery {
    ReadQuery {
        from: TableRef::with_repo("hot", "users"),
        select: Select {
            items: vec![
                SelectItem::Field {
                    path: vec!["id".into()],
                    alias: Some("k".into()),
                },
                SelectItem::Aggregate {
                    func: AggFunc::Sum,
                    field: AggregateField::Field(vec!["amount".into()]),
                    input: None,
                    alias: None,
                    distinct: true,
                },
                SelectItem::Function {
                    name: "strings/upper".into(),
                    args: vec![FilterValue::FieldRef {
                        path: vec!["name".into()],
                    }],
                    alias: None,
                },
            ],
            distinct: true,
        },
        r#where: Some(Filter::Eq {
            field: vec!["status".into()],
            value: FilterValue::Int(1),
        }),
        group_by: Some(crate::read::GroupBy {
            fields: vec![vec!["region".into()]],
            having: Some(Filter::Eq {
                field: vec!["region".into()],
                value: FilterValue::String("eu".into()),
            }),
        }),
        order_by: Some(crate::read::OrderBy {
            items: vec![OrderByItem {
                field: vec!["ts".into()],
                direction: OrderDirection::Desc,
                nulls: Some(NullsOrder::Last),
            }],
        }),
        pagination: Pagination::Page {
            page: 2,
            page_size: 50,
        },
        count_total: true,
        temporal: Temporal::AsOf { at: At::Version(9) },
        with_version: true,
        explain: true,
    }
}

const POPULATED_NUMERIC: &[u8] = &[
    0x8a, 0x00, 0x92, 0xa3, b'h', b'o', b't', 0xa5, b'u', b's', b'e', b'r', b's', 0x01, 0x82, 0x00,
    0x93, 0x81, 0x01, 0x82, 0x00, 0x91, 0xa2, b'i', b'd', 0x01, 0xa1, b'k', 0x81, 0x02, 0x83, 0x00,
    0x01, 0x01, 0x81, 0x00, 0x91, 0xa6, b'a', b'm', b'o', b'u', b'n', b't', 0x04, 0xc3, 0x81, 0x05,
    0x82, 0x00, 0xad, b's', b't', b'r', b'i', b'n', b'g', b's', b'/', b'u', b'p', b'p', b'e', b'r',
    0x01, 0x91, 0x81, 0x07, 0x81, 0x00, 0x91, 0xa4, b'n', b'a', b'm', b'e', 0x01, 0xc3, 0x02, 0x81,
    0x00, 0x82, 0x00, 0x91, 0xa6, b's', b't', b'a', b't', b'u', b's', 0x01, 0x81, 0x02, 0x01, 0x03,
    0x82, 0x00, 0x91, 0x91, 0xa6, b'r', b'e', b'g', b'i', b'o', b'n', 0x01, 0x81, 0x00, 0x82, 0x00,
    0x91, 0xa6, b'r', b'e', b'g', b'i', b'o', b'n', 0x01, 0x81, 0x05, 0xa2, b'e', b'u', 0x04, 0x81,
    0x00, 0x91, 0x83, 0x00, 0x91, 0xa2, b't', b's', 0x01, 0x01, 0x02, 0x01, 0x05, 0x81, 0x01, 0x82,
    0x00, 0x02, 0x01, 0x32, 0x06, 0xc3, 0x07, 0x81, 0x01, 0x81, 0x00, 0x81, 0x00, 0x09, 0x08, 0xc3,
    0x09, 0xc3,
];
const POPULATED_NAMED: &[u8] = &[
    0x8a, 0xa4, b'f', b'r', b'o', b'm', 0x92, 0xa3, b'h', b'o', b't', 0xa5, b'u', b's', b'e', b'r',
    b's', 0xa6, b's', b'e', b'l', b'e', b'c', b't', 0x82, 0xa5, b'i', b't', b'e', b'm', b's', 0x93,
    0x83, 0xa4, b't', b'y', b'p', b'e', 0xa5, b'f', b'i', b'e', b'l', b'd', 0xa4, b'p', b'a', b't',
    b'h', 0x91, 0xa2, b'i', b'd', 0xa5, b'a', b'l', b'i', b'a', b's', 0xa1, b'k', 0x84, 0xa4, b't',
    b'y', b'p', b'e', 0xa9, b'a', b'g', b'g', b'r', b'e', b'g', b'a', b't', b'e', 0xa4, b'f', b'u',
    b'n', b'c', 0xa3, b's', b'u', b'm', 0xa5, b'f', b'i', b'e', b'l', b'd', 0x91, 0xa6, b'a', b'm',
    b'o', b'u', b'n', b't', 0xa8, b'd', b'i', b's', b't', b'i', b'n', b'c', b't', 0xc3, 0x83, 0xa4,
    b't', b'y', b'p', b'e', 0xa8, b'f', b'u', b'n', b'c', b't', b'i', b'o', b'n', 0xa4, b'n', b'a',
    b'm', b'e', 0xad, b's', b't', b'r', b'i', b'n', b'g', b's', b'/', b'u', b'p', b'p', b'e', b'r',
    0xa4, b'a', b'r', b'g', b's', 0x91, 0x81, 0xa4, 0x24, b'r', b'e', b'f', 0x91, 0xa4, b'n', b'a',
    b'm', b'e', 0xa8, b'd', b'i', b's', b't', b'i', b'n', b'c', b't', 0xc3, 0xa5, b'w', b'h', b'e',
    b'r', b'e', 0x83, 0xa2, b'o', b'p', 0xa2, b'e', b'q', 0xa5, b'f', b'i', b'e', b'l', b'd', 0x91,
    0xa6, b's', b't', b'a', b't', b'u', b's', 0xa5, b'v', b'a', b'l', b'u', b'e', 0x01, 0xa8, b'g',
    b'r', b'o', b'u', b'p', b'_', b'b', b'y', 0x82, 0xa6, b'f', b'i', b'e', b'l', b'd', b's', 0x91,
    0x91, 0xa6, b'r', b'e', b'g', b'i', b'o', b'n', 0xa6, b'h', b'a', b'v', b'i', b'n', b'g', 0x83,
    0xa2, b'o', b'p', 0xa2, b'e', b'q', 0xa5, b'f', b'i', b'e', b'l', b'd', 0x91, 0xa6, b'r', b'e',
    b'g', b'i', b'o', b'n', 0xa5, b'v', b'a', b'l', b'u', b'e', 0xa2, b'e', b'u', 0xa8, b'o', b'r',
    b'd', b'e', b'r', b'_', b'b', b'y', 0x81, 0xa5, b'i', b't', b'e', b'm', b's', 0x91, 0x83, 0xa5,
    b'f', b'i', b'e', b'l', b'd', 0x91, 0xa2, b't', b's', 0xa9, b'd', b'i', b'r', b'e', b'c', b't',
    b'i', b'o', b'n', 0xa4, b'd', b'e', b's', b'c', 0xa5, b'n', b'u', b'l', b'l', b's', 0xa4, b'l',
    b'a', b's', b't', 0xaa, b'p', b'a', b'g', b'i', b'n', b'a', b't', b'i', b'o', b'n', 0x83, 0xa4,
    b'm', b'o', b'd', b'e', 0xa4, b'P', b'a', b'g', b'e', 0xa4, b'p', b'a', b'g', b'e', 0x02, 0xa9,
    b'p', b'a', b'g', b'e', b'_', b's', b'i', b'z', b'e', 0x32, 0xab, b'c', b'o', b'u', b'n', b't',
    b'_', b't', b'o', b't', b'a', b'l', 0xc3, 0xa8, b't', b'e', b'm', b'p', b'o', b'r', b'a', b'l',
    0x82, 0xa4, b'k', b'i', b'n', b'd', 0xa5, b'a', b's', b'_', b'o', b'f', 0xa2, b'a', b't', 0x81,
    0xa7, b'v', b'e', b'r', b's', b'i', b'o', b'n', 0x09, 0xac, b'w', b'i', b't', b'h', b'_', b'v',
    b'e', b'r', b's', b'i', b'o', b'n', 0xc3, 0xa7, b'e', b'x', b'p', b'l', b'a', b'i', b'n', 0xc3,
];

#[test]
fn read_query_fully_populated_has_exact_numeric_and_named_bytes() {
    let value = populated_query();
    assert_eq!(wire_encode(&value).unwrap(), POPULATED_NUMERIC);
    assert_eq!(wire_decode::<ReadQuery>(POPULATED_NUMERIC).unwrap(), value);
    assert_eq!(rmp_serde::to_vec_named(&value).unwrap(), POPULATED_NAMED);
    assert_eq!(
        rmp_serde::from_slice::<ReadQuery>(POPULATED_NAMED).unwrap(),
        value
    );
}

#[test]
fn read_query_empty_has_exact_numeric_and_named_bytes() {
    let value = smallest_query();
    assert_eq!(wire_encode(&value).unwrap(), SMALLEST_NUMERIC);
    assert_eq!(wire_decode::<ReadQuery>(SMALLEST_NUMERIC).unwrap(), value);
    assert_eq!(rmp_serde::to_vec_named(&value).unwrap(), SMALLEST_NAMED);
    assert_eq!(
        rmp_serde::from_slice::<ReadQuery>(SMALLEST_NAMED).unwrap(),
        value
    );
}

#[test]
fn read_query_typed_refusals_reject_unknown_and_positional_inputs() {
    let unknown_id = [
        0x83, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x01, 0x82, 0x00, 0x91, 0x00, 0x01, 0xc2,
        0x0a, 0xc0,
    ];
    let error = wire_decode::<ReadQuery>(&unknown_id).expect_err("unknown ReadQuery field decoded");
    assert!(
        typed_error_contract::matches(&error, Expected::Decode),
        "{error:?}"
    );
    match &error {
        StrictIdsError::Decode(rmp_serde::decode::Error::Syntax(message)) => {
            assert_eq!(
                message,
                "invalid value: integer `10`, expected field index 0 <= i < 10"
            );
        }
        other => panic!("{other:?}"),
    }
    let positional = [0x91, 0xa5, b'u', b's', b'e', b'r', b's'];
    assert!(matches!(
        wire_decode::<ReadQuery>(&positional),
        Err(StrictIdsError::PositionalStruct)
    ));
}
