use crate::filter::FilterValue;
use crate::read::{AggFunc, AggregateField, FieldId, IdPath, SelectExpr, SelectItem};
use crate::wire::codec::tests::derive::typed_error_contract;
use crate::wire::codec::{wire_decode, wire_encode, StrictIdsError};
use serde::{Deserialize, Serialize};

fn deserialize_aggregate_input<'de, D>(deserializer: D) -> Result<Option<FilterValue>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    FilterValue::deserialize(deserializer).map(Some)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
enum SelectExprValueTwin {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    String(String),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum SelectExprTwin {
    Add {
        left: Box<SelectExprTwin>,
        right: Box<SelectExprTwin>,
    },
    Sub {
        left: Box<SelectExprTwin>,
        right: Box<SelectExprTwin>,
    },
    Mul {
        left: Box<SelectExprTwin>,
        right: Box<SelectExprTwin>,
    },
    Div {
        left: Box<SelectExprTwin>,
        right: Box<SelectExprTwin>,
    },
    Field {
        path: Vec<u64>,
    },
    Literal {
        value: SelectExprValueTwin,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum SelectItemTwin {
    All,
    Field {
        path: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        alias: Option<String>,
    },
    Aggregate {
        func: AggFunc,
        field: AggregateField,
        #[serde(
            default,
            deserialize_with = "deserialize_aggregate_input",
            skip_serializing_if = "Option::is_none"
        )]
        input: Option<FilterValue>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        alias: Option<String>,
        #[serde(default)]
        distinct: bool,
    },
    CountAll {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        alias: Option<String>,
    },
    AggregateFn {
        name: String,
        field: AggregateField,
        #[serde(
            default,
            deserialize_with = "deserialize_aggregate_input",
            skip_serializing_if = "Option::is_none"
        )]
        input: Option<FilterValue>,
        #[serde(default)]
        args: Vec<FilterValue>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        alias: Option<String>,
        #[serde(default)]
        distinct: bool,
    },
    Function {
        name: String,
        #[serde(default)]
        args: Vec<FilterValue>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        alias: Option<String>,
    },
    #[serde(rename = "expr")]
    Expression {
        expr: SelectExprTwin,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        alias: Option<String>,
    },
}

#[test]
fn select_item_supported_variants_have_exact_numeric_and_named_bytes() {
    let cases = [
        (SelectItem::All, SelectItemTwin::All, vec![0x00]),
        (
            SelectItem::Field {
                path: vec!["catalog".to_string(), "orders".to_string()],
                alias: None,
            },
            SelectItemTwin::Field {
                path: vec!["catalog".to_string(), "orders".to_string()],
                alias: None,
            },
            vec![
                0x81, 0x01, 0x81, 0x00, 0x92, 0xa7, b'c', b'a', b't', b'a', b'l', b'o', b'g', 0xa6,
                b'o', b'r', b'd', b'e', b'r', b's',
            ],
        ),
        (
            SelectItem::Field {
                path: vec!["catalog".to_string(), "orders".to_string()],
                alias: Some("order_label".to_string()),
            },
            SelectItemTwin::Field {
                path: vec!["catalog".to_string(), "orders".to_string()],
                alias: Some("order_label".to_string()),
            },
            vec![
                0x81, 0x01, 0x82, 0x00, 0x92, 0xa7, b'c', b'a', b't', b'a', b'l', b'o', b'g', 0xa6,
                b'o', b'r', b'd', b'e', b'r', b's', 0x01, 0xab, b'o', b'r', b'd', b'e', b'r', b'_',
                b'l', b'a', b'b', b'e', b'l',
            ],
        ),
        (
            SelectItem::Expression {
                expr: SelectExpr::Literal {
                    value: crate::read::SelectExprValue::Int(5),
                },
                alias: None,
            },
            SelectItemTwin::Expression {
                expr: SelectExprTwin::Literal {
                    value: SelectExprValueTwin::Int(5),
                },
                alias: None,
            },
            vec![
                0x81, 0x06, 0x81, 0x00, 0x81, 0x05, 0x81, 0x00, 0x81, 0x02, 0x05,
            ],
        ),
        (
            SelectItem::Expression {
                expr: SelectExpr::Field {
                    path: IdPath::new(vec![FieldId::new(17).unwrap()]).unwrap(),
                },
                alias: None,
            },
            SelectItemTwin::Expression {
                expr: SelectExprTwin::Field { path: vec![17] },
                alias: None,
            },
            vec![0x81, 0x06, 0x81, 0x00, 0x81, 0x04, 0x81, 0x00, 0x91, 0x11],
        ),
        (
            SelectItem::Expression {
                expr: SelectExpr::Field {
                    path: IdPath::new(vec![FieldId::new(17).unwrap()]).unwrap(),
                },
                alias: Some("lbl".to_string()),
            },
            SelectItemTwin::Expression {
                expr: SelectExprTwin::Field { path: vec![17] },
                alias: Some("lbl".to_string()),
            },
            vec![
                0x81, 0x06, 0x82, 0x00, 0x81, 0x04, 0x81, 0x00, 0x91, 0x11, 0x01, 0xa3, b'l', b'b',
                b'l',
            ],
        ),
        (
            SelectItem::CountAll { alias: None },
            SelectItemTwin::CountAll { alias: None },
            vec![0x81, 0x03, 0x80],
        ),
        (
            SelectItem::CountAll {
                alias: Some("total_rows".to_string()),
            },
            SelectItemTwin::CountAll {
                alias: Some("total_rows".to_string()),
            },
            vec![
                0x81, 0x03, 0x81, 0x00, 0xaa, b't', b'o', b't', b'a', b'l', b'_', b'r', b'o', b'w',
                b's',
            ],
        ),
    ];

    for (value, twin, golden) in cases {
        let named = rmp_serde::to_vec_named(&value);
        if matches!(&value, SelectItem::Function { args, .. } if args.iter().any(|arg| matches!(arg, FilterValue::QueryRef { .. })))
        {
            assert!(named.is_err());
        } else {
            let named = named.unwrap();
            assert_eq!(named, rmp_serde::to_vec_named(&twin).unwrap());
            assert_eq!(rmp_serde::from_slice::<SelectItem>(&named).unwrap(), value);
        }
        assert_eq!(wire_encode(&value).unwrap(), golden);
        assert_eq!(wire_decode::<SelectItem>(&golden).unwrap(), value);
    }

    let expression_literal = SelectItem::Expression {
        expr: SelectExpr::Literal {
            value: crate::read::SelectExprValue::Int(5),
        },
        alias: None,
    };
    assert_eq!(
        rmp_serde::to_vec_named(&expression_literal).unwrap(),
        [
            0x82, 0xa4, b't', b'y', b'p', b'e', 0xa4, b'e', b'x', b'p', b'r', 0xa4, b'e', b'x',
            b'p', b'r', 0x82, 0xa2, b'o', b'p', 0xa7, b'l', b'i', b't', b'e', b'r', b'a', b'l',
            0xa5, b'v', b'a', b'l', b'u', b'e', 0x05,
        ]
    );

    // Literal named string-key map: {"type":"field","path":["catalog","orders"]}.
    assert_eq!(
        rmp_serde::to_vec_named(&SelectItem::Field {
            path: vec!["catalog".to_string(), "orders".to_string()],
            alias: None,
        })
        .unwrap(),
        [
            0x82, 0xa4, b't', b'y', b'p', b'e', 0xa5, b'f', b'i', b'e', b'l', b'd', 0xa4, b'p',
            b'a', b't', b'h', 0x92, 0xa7, b'c', b'a', b't', b'a', b'l', b'o', b'g', 0xa6, b'o',
            b'r', b'd', b'e', b'r', b's',
        ]
    );
}

#[test]
fn select_item_follows_the_shared_typed_error_contract() {
    // SelectItem has unit id 0 (All) and payload id 1 (Field), as required by the helper.
    typed_error_contract::assert_cases::<SelectItem>("SelectItem");
}

#[test]
fn select_item_rejects_unknown_and_positional_field_payloads() {
    // Field declares ids 0 (path) and 1 (alias); id 2 is unknown and denied.
    let unknown_field = [0x81, 0x01, 0x82, 0x00, 0x90, 0x02, 0xc0];
    assert!(matches!(
        wire_decode::<SelectItem>(&unknown_field),
        Err(StrictIdsError::Decode(_))
    ));

    // Positional arrays are rejected instead of the indexed payload map.
    let positional = [0x81, 0x01, 0x92, 0x90, 0xc0];
    assert!(matches!(
        wire_decode::<SelectItem>(&positional),
        Err(StrictIdsError::PositionalStruct)
    ));
}

#[test]
fn select_item_aggregate_variants_have_exact_numeric_and_named_bytes() {
    // Variant ids: Aggregate=2, AggregateFn=4, Function=5.
    // Aggregate member ids: func=0, field=1, input=2, alias=3, distinct=4.
    // AggregateFn: name=0, field=1, input=2, args=3, alias=4, distinct=5.
    // Function: name=0, args=1, alias=2.
    let count_all = AggregateField::All;
    let field_x = AggregateField::Field(vec!["x".to_string()]);
    let cases: [(SelectItem, SelectItemTwin, Vec<u8>); 11] = [
        // Aggregate minimal: func Count(0), field All(1), distinct false; input/alias skipped.
        // 9 bytes; recount: 81 02 (2) + 83 (1) + [00+00=2] + [01+01=2] + [04+c2=2].
        (
            SelectItem::Aggregate {
                func: AggFunc::Count,
                field: count_all.clone(),
                input: None,
                alias: None,
                distinct: false,
            },
            SelectItemTwin::Aggregate {
                func: AggFunc::Count,
                field: AggregateField::All,
                input: None,
                alias: None,
                distinct: false,
            },
            vec![0x81, 0x02, 0x83, 0x00, 0x00, 0x01, 0x01, 0x04, 0xc2],
        ),
        // Aggregate + input = FilterValue::Int(7) (wire slot 02 81 02 07).
        // 13 bytes; recount: 81 02 (2) + 84 (1) + [00+00=2] + [01+01=2]
        // + [02+81 02 07=5] + [04+c2=2].
        (
            SelectItem::Aggregate {
                func: AggFunc::Count,
                field: count_all.clone(),
                input: Some(FilterValue::Int(7)),
                alias: None,
                distinct: false,
            },
            SelectItemTwin::Aggregate {
                func: AggFunc::Count,
                field: AggregateField::All,
                input: Some(FilterValue::Int(7)),
                alias: None,
                distinct: false,
            },
            vec![
                0x81, 0x02, 0x84, 0x00, 0x00, 0x01, 0x01, 0x02, 0x81, 0x02, 0x07, 0x04, 0xc2,
            ],
        ),
        // Aggregate with AggregateField::Field(["x"]) (numeric {0: ["x"]}).
        // 13 bytes; recount: 81 02 (2) + 83 (1) + [00+01=2] + [01+81 00 91 a1"x"=6]
        // + [04+c2=2].
        (
            SelectItem::Aggregate {
                func: AggFunc::Sum,
                field: field_x.clone(),
                input: None,
                alias: None,
                distinct: false,
            },
            SelectItemTwin::Aggregate {
                func: AggFunc::Sum,
                field: AggregateField::Field(vec!["x".to_string()]),
                input: None,
                alias: None,
                distinct: false,
            },
            vec![
                0x81, 0x02, 0x83, 0x00, 0x01, 0x01, 0x81, 0x00, 0x91, 0xa1, b'x', 0x04, 0xc2,
            ],
        ),
        // AggregateFn minimal: name "f", field All, args [], distinct false.
        // 12 bytes; recount: 81 04 (2) + 84 (1) + [00+a1"f"=3] + [01+01=2]
        // + [03+90=2] + [05+c2=2].
        (
            SelectItem::AggregateFn {
                name: "f".to_string(),
                field: count_all.clone(),
                input: None,
                args: Vec::new(),
                alias: None,
                distinct: false,
            },
            SelectItemTwin::AggregateFn {
                name: "f".to_string(),
                field: AggregateField::All,
                input: None,
                args: Vec::new(),
                alias: None,
                distinct: false,
            },
            vec![
                0x81, 0x04, 0x84, 0x00, 0xa1, b'f', 0x01, 0x01, 0x03, 0x90, 0x05, 0xc2,
            ],
        ),
        // AggregateFn + input = FilterValue::Null (wire 0x00 — untagged Null passthrough).
        // 14 bytes; recount: 81 04 (2) + 85 (1) + [00+a1"f"=3] + [01+01=2]
        // + [02+00=2] + [03+90=2] + [05+c2=2].
        (
            SelectItem::AggregateFn {
                name: "f".to_string(),
                field: count_all.clone(),
                input: Some(FilterValue::Null),
                args: Vec::new(),
                alias: None,
                distinct: false,
            },
            SelectItemTwin::AggregateFn {
                name: "f".to_string(),
                field: AggregateField::All,
                input: Some(FilterValue::Null),
                args: Vec::new(),
                alias: None,
                distinct: false,
            },
            vec![
                0x81, 0x04, 0x85, 0x00, 0xa1, b'f', 0x01, 0x01, 0x02, 0x00, 0x03, 0x90, 0x05, 0xc2,
            ],
        ),
        // Function minimal: name "f", args []. 8 bytes; recount: 81 05 (2) + 82 (1)
        // + [00+a1"f"=3] + [01+90=2].
        (
            SelectItem::Function {
                name: "f".to_string(),
                args: Vec::new(),
                alias: None,
            },
            SelectItemTwin::Function {
                name: "f".to_string(),
                args: Vec::new(),
                alias: None,
            },
            vec![0x81, 0x05, 0x82, 0x00, 0xa1, b'f', 0x01, 0x90],
        ),
        // Function args: literal Int(7) + field-reference $ref + $query operand forms.
        // 24 bytes; recount: 81 05 (2) + 82 (1) + [00+a1"f"=3]
        // + [01+93 + Int FV 81 02 07 + $ref FV 81 07 81 00 91 11 + $query FV 81 08 81 00 a1"q" = 18].
        (
            SelectItem::Function {
                name: "f".to_string(),
                args: vec![
                    FilterValue::Int(7),
                    FilterValue::FieldRef {
                        path: IdPath::new(vec![FieldId::new(17).unwrap()]).unwrap(),
                    },
                    FilterValue::QueryRef {
                        reference: crate::read::RefStep {
                            op: crate::read::OpSlot(0),
                            steps: Vec::new(),
                        },
                    },
                ],
                alias: None,
            },
            SelectItemTwin::Function {
                name: "f".to_string(),
                args: vec![
                    FilterValue::Int(7),
                    FilterValue::FieldRef {
                        path: IdPath::new(vec![FieldId::new(17).unwrap()]).unwrap(),
                    },
                    FilterValue::QueryRef {
                        reference: crate::read::RefStep {
                            op: crate::read::OpSlot(0),
                            steps: Vec::new(),
                        },
                    },
                ],
                alias: None,
            },
            vec![
                0x81, 0x05, 0x82, 0x00, 0xa1, b'f', 0x01,
                0x93, // variant + name + args header
                0x81, 0x02, 0x07, // Int(7)
                0x81, 0x07, 0x81, 0x00, 0x91, 0x11, // $ref [17]
                0x81, 0x08, 0x82, 0x00, 0x00, 0x01, 0x90, // query-ref slot 0
            ],
        ),
        // Aggregate + alias "t": ids {0,1,3,4} -> fixmap4.
        // 12 bytes; recount: 81 02 (2) + 84 (1) + [00+00=2] + [01+01=2]
        // + [03+a1"t"=3] + [04+c2=2].
        (
            SelectItem::Aggregate {
                func: AggFunc::Count,
                field: count_all.clone(),
                input: None,
                alias: Some("t".to_string()),
                distinct: false,
            },
            SelectItemTwin::Aggregate {
                func: AggFunc::Count,
                field: AggregateField::All,
                input: None,
                alias: Some("t".to_string()),
                distinct: false,
            },
            vec![
                0x81, 0x02, 0x84, 0x00, 0x00, 0x01, 0x01, 0x03, 0xa1, b't', 0x04, 0xc2,
            ],
        ),
        // AggregateFn + args [Int(7), $ref["x"]] (literal + field reference):
        // ids {0,1,3,5} -> fixmap4.
        // 22 bytes; recount: 81 04 (2) + 84 (1) + [00+a1"f"=3] + [01+01=2]
        // + [03 + 92 + Int FV 81 02 07 + $ref FV 81 07 81 00 91 11 = 12]
        // + [05+c2=2].
        (
            SelectItem::AggregateFn {
                name: "f".to_string(),
                field: count_all.clone(),
                input: None,
                args: vec![
                    FilterValue::Int(7),
                    FilterValue::FieldRef {
                        path: IdPath::new(vec![FieldId::new(17).unwrap()]).unwrap(),
                    },
                ],
                alias: None,
                distinct: false,
            },
            SelectItemTwin::AggregateFn {
                name: "f".to_string(),
                field: AggregateField::All,
                input: None,
                args: vec![
                    FilterValue::Int(7),
                    FilterValue::FieldRef {
                        path: IdPath::new(vec![FieldId::new(17).unwrap()]).unwrap(),
                    },
                ],
                alias: None,
                distinct: false,
            },
            vec![
                0x81, 0x04, 0x84, 0x00, 0xa1, b'f', 0x01, 0x01, 0x03, 0x92, 0x81, 0x02, 0x07, 0x81,
                0x07, 0x81, 0x00, 0x91, 0x11, 0x05, 0xc2,
            ],
        ),
        // AggregateFn + alias "t": ids {0,1,3,4,5} -> fixmap5.
        // 15 bytes; recount: 81 04 (2) + 85 (1) + [00+a1"f"=3] + [01+01=2]
        // + [03+90=2] + [04+a1"t"=3] + [05+c2=2].
        (
            SelectItem::AggregateFn {
                name: "f".to_string(),
                field: count_all.clone(),
                input: None,
                args: Vec::new(),
                alias: Some("t".to_string()),
                distinct: false,
            },
            SelectItemTwin::AggregateFn {
                name: "f".to_string(),
                field: AggregateField::All,
                input: None,
                args: Vec::new(),
                alias: Some("t".to_string()),
                distinct: false,
            },
            vec![
                0x81, 0x04, 0x85, 0x00, 0xa1, b'f', 0x01, 0x01, 0x03, 0x90, 0x04, 0xa1, b't', 0x05,
                0xc2,
            ],
        ),
        // Function + alias "t": ids {0,1,2} -> fixmap3.
        // 11 bytes; recount: 81 05 (2) + 83 (1) + [00+a1"f"=3] + [01+90=2]
        // + [02+a1"t"=3].
        (
            SelectItem::Function {
                name: "f".to_string(),
                args: Vec::new(),
                alias: Some("t".to_string()),
            },
            SelectItemTwin::Function {
                name: "f".to_string(),
                args: Vec::new(),
                alias: Some("t".to_string()),
            },
            vec![
                0x81, 0x05, 0x83, 0x00, 0xa1, b'f', 0x01, 0x90, 0x02, 0xa1, b't',
            ],
        ),
    ];

    for (value, twin, golden) in cases {
        let named = rmp_serde::to_vec_named(&value);
        let twin_named = rmp_serde::to_vec_named(&twin);
        match (named, twin_named) {
            (Ok(named), Ok(twin_named)) => {
                assert_eq!(named, twin_named);
                assert_eq!(rmp_serde::from_slice::<SelectItem>(&named).unwrap(), value);
            }
            (Err(_), Err(_)) => {}
            _ => panic!("named codec refusal must agree between value and twin"),
        }
        assert_eq!(wire_encode(&value).unwrap(), golden);
        assert_eq!(wire_decode::<SelectItem>(&golden).unwrap(), value);
    }
}

#[test]
fn select_item_aggregate_variants_reject_unknown_and_positional_payloads() {
    // Aggregate known ids are 0..4; id 5 is unknown and denied.
    assert!(matches!(
        wire_decode::<SelectItem>(&[0x81, 0x02, 0x83, 0x00, 0x00, 0x01, 0x01, 0x05, 0xc0]),
        Err(StrictIdsError::Decode(_))
    ));
    // AggregateFn known ids are 0..5; id 6 is unknown and denied.
    assert!(matches!(
        wire_decode::<SelectItem>(&[
            0x81, 0x04, 0x84, 0x00, 0xa1, b'f', 0x01, 0x01, 0x03, 0x90, 0x06, 0xc0
        ]),
        Err(StrictIdsError::Decode(_))
    ));
    // Function known ids are 0..2; id 3 is unknown and denied.
    assert!(matches!(
        wire_decode::<SelectItem>(&[0x81, 0x05, 0x83, 0x00, 0xa1, b'f', 0x01, 0x90, 0x03, 0xc0]),
        Err(StrictIdsError::Decode(_))
    ));
    // Positional payloads for Aggregate, AggregateFn and Function.
    for variant in [0x02u8, 0x04, 0x05] {
        assert!(
            matches!(
                wire_decode::<SelectItem>(&[0x81, variant, 0x92, 0x00, 0xc0]),
                Err(StrictIdsError::PositionalStruct)
            ),
            "variant {variant}"
        );
    }
}

#[test]
fn select_item_aggregate_input_nil_is_the_unit_index_not_a_bare_nil() {
    // Numeric `FilterValue::Null` is the unit index `00` (the encoder's own
    // output); a bare MessagePack nil `c0` in the `input` slot is not a
    // numeric form and is refused as an invalid enum shape.
    let with_unit = [
        0x81, 0x02, 0x84, 0x00, 0x00, 0x01, 0x01, 0x02, 0x00, 0x04, 0xc2,
    ];
    let with_nil = [
        0x81, 0x02, 0x84, 0x00, 0x00, 0x01, 0x01, 0x02, 0xc0, 0x04, 0xc2,
    ];
    let expected = SelectItem::Aggregate {
        func: AggFunc::Count,
        field: AggregateField::All,
        input: Some(FilterValue::Null),
        alias: None,
        distinct: false,
    };
    assert_eq!(wire_decode::<SelectItem>(&with_unit).unwrap(), expected);
    assert_eq!(wire_encode(&expected).unwrap(), with_unit);
    assert!(matches!(
        wire_decode::<SelectItem>(&with_nil),
        Err(StrictIdsError::InvalidShape)
    ));
}

// Aggregate, AggregateFn and Function now HAVE successful numeric+named
// oracles (see `select_item_aggregate_variants_have_exact_numeric_and_named_bytes`
// and the reject/nil-input tests above): AggFunc pins as unit-variant indexes
// on the wire ("count" strings only in named mode), AggregateField and the
// literal/`$ref`/`$query` FilterValue forms round-trip through the passthrough.
// The operand-bearing `$expr`/`$cond` FilterValue forms stay unpinned here —
// they are already pinned as FilterValue ids 10/11 in
// `read_side/filter/filter_value_tests.rs`, and no SelectItem-level golden
// re-pins them.
