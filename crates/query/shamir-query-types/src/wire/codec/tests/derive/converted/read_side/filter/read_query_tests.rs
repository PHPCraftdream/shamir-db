use crate::read::filter::{Cond, Filter, FilterValue};
use crate::read::{ReadQuery, Select};
use crate::wire::codec::{wire_decode, wire_encode};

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
