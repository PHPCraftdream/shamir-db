use crate::wire::codec::tests::derive::typed_error_contract;
use serde::{Deserialize, Serialize};
use shamir_wire_derive::WireCodec;
use std::fmt;

#[derive(Debug, Clone, PartialEq, WireCodec)]
#[serde(
    remote = "Self",
    tag = "op",
    rename_all = "snake_case",
    deny_unknown_fields
)]
#[wire_codec(crate = "crate")]
enum Recursive {
    Stop,
    Wrap {
        inner: Box<Recursive>,
    },
    Pair {
        left: Box<Recursive>,
        children: Vec<Recursive>,
        #[serde(default)]
        count: u8,
        #[serde(skip_serializing_if = "Option::is_none")]
        note: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum RecursiveTwin {
    Stop,
    Wrap {
        inner: Box<RecursiveTwin>,
    },
    Pair {
        left: Box<RecursiveTwin>,
        children: Vec<RecursiveTwin>,
        #[serde(default)]
        count: u8,
        #[serde(skip_serializing_if = "Option::is_none")]
        note: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, WireCodec)]
#[serde(
    remote = "Self",
    tag = "kind",
    content = "value",
    rename_all = "snake_case",
    deny_unknown_fields
)]
#[wire_codec(crate = "crate")]
enum Adjacent {
    Unit,
    Value(u8),
    Named { text: String },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    content = "value",
    rename_all = "snake_case",
    deny_unknown_fields
)]
enum AdjacentTwin {
    Unit,
    Value(u8),
    Named { text: String },
}

#[derive(Debug, Clone, PartialEq, WireCodec)]
#[serde(
    remote = "Self",
    tag = "kind",
    rename_all = "snake_case",
    deny_unknown_fields
)]
#[wire_codec(crate = "crate")]
enum AttributeCoverage {
    #[serde(rename = "unit_alias")]
    Unit,
    #[serde(rename = "new_alias")]
    Newtype(Option<Vec<u8>>),
    Struct {
        #[serde(default, skip_serializing_if = "Option::is_none", alias = "legacy")]
        optional: Option<u8>,
        #[serde(default)]
        bytes: Vec<u8>,
        #[serde(with = "serde_bytes")]
        blob: Vec<u8>,
        #[serde(deserialize_with = "deserialize_number")]
        amount: u8,
    },
}

fn deserialize_number<'de, D: serde::Deserializer<'de>>(d: D) -> Result<u8, D::Error> {
    u8::deserialize(d)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum AttributeCoverageTwin {
    #[serde(rename = "unit_alias")]
    Unit,
    #[serde(rename = "new_alias")]
    Newtype(Option<Vec<u8>>),
    Struct {
        #[serde(default, skip_serializing_if = "Option::is_none", alias = "legacy")]
        optional: Option<u8>,
        #[serde(default)]
        bytes: Vec<u8>,
        #[serde(with = "serde_bytes")]
        blob: Vec<u8>,
        #[serde(deserialize_with = "deserialize_number")]
        amount: u8,
    },
}

#[derive(Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Closed {
    value: Option<u8>,
}
#[derive(Debug, Deserialize, PartialEq)]
struct Permissive {
    value: Option<u8>,
}

fn round_trip<T>(value: T) -> T
where
    T: Serialize + for<'de> Deserialize<'de> + PartialEq + fmt::Debug,
{
    let bytes = crate::wire::codec::wire_encode(&value).unwrap();
    let decoded = crate::wire::codec::wire_decode(&bytes).unwrap();
    assert_eq!(decoded, value);
    decoded
}

fn assert_error<T: serde::de::DeserializeOwned + std::fmt::Debug>(
    bytes: &[u8],
    expected: typed_error_contract::Expected,
) {
    let error = crate::wire::codec::wire_decode::<T>(bytes).unwrap_err();
    assert!(typed_error_contract::matches(&error, expected), "{error:?}");
}

#[test]
fn recursive_derive_named_equivalence_bytes_and_depth_8() {
    let values = [
        (Recursive::Stop, RecursiveTwin::Stop, vec![0x00]),
        (
            Recursive::Wrap {
                inner: Box::new(Recursive::Stop),
            },
            RecursiveTwin::Wrap {
                inner: Box::new(RecursiveTwin::Stop),
            },
            vec![0x81, 0x01, 0x81, 0x00, 0x00],
        ),
        (
            Recursive::Pair {
                left: Box::new(Recursive::Stop),
                children: vec![],
                count: 3,
                note: None,
            },
            RecursiveTwin::Pair {
                left: Box::new(RecursiveTwin::Stop),
                children: vec![],
                count: 3,
                note: None,
            },
            // `note` is None and skipped, so the payload map has three entries, not four.
            vec![0x81, 0x02, 0x83, 0x00, 0x00, 0x01, 0x90, 0x02, 0x03],
        ),
    ];
    for (value, twin, golden) in values {
        let named = rmp_serde::to_vec_named(&value).unwrap();
        assert_eq!(named, rmp_serde::to_vec_named(&twin).unwrap());
        assert_eq!(rmp_serde::from_slice::<Recursive>(&named).unwrap(), value);
        assert_eq!(crate::wire::codec::wire_encode(&value).unwrap(), golden);
        assert_eq!(round_trip(value.clone()), value);
    }
    let deep = (0..8).fold(Recursive::Stop, |inner, _| Recursive::Wrap {
        inner: Box::new(inner),
    });
    assert_eq!(round_trip(deep.clone()), deep);
}

#[test]
fn adjacent_derive_named_equivalence_bytes_and_depth_8() {
    for (value, twin, golden) in [
        (Adjacent::Unit, AdjacentTwin::Unit, vec![0x00]),
        (
            Adjacent::Value(7),
            AdjacentTwin::Value(7),
            vec![0x81, 0x01, 0x07],
        ),
        (
            Adjacent::Named { text: "x".into() },
            AdjacentTwin::Named { text: "x".into() },
            vec![0x81, 0x02, 0x81, 0x00, 0xa1, b'x'],
        ),
    ] {
        let named = rmp_serde::to_vec_named(&value).unwrap();
        assert_eq!(named, rmp_serde::to_vec_named(&twin).unwrap());
        assert_eq!(rmp_serde::from_slice::<Adjacent>(&named).unwrap(), value);
        assert_eq!(crate::wire::codec::wire_encode(&value).unwrap(), golden);
        assert_eq!(round_trip(value.clone()), value);
    }
    let deep = (0..8).fold(Adjacent::Value(1), |inner, _| Adjacent::Named {
        text: format!("{inner:?}"),
    });
    assert_eq!(round_trip(deep.clone()), deep);
}

#[test]
fn observed_combinations_have_named_and_numeric_behavior() {
    let value = AttributeCoverage::Struct {
        optional: Some(2),
        bytes: vec![3],
        blob: vec![4, 5],
        amount: 6,
    };
    let twin = AttributeCoverageTwin::Struct {
        optional: Some(2),
        bytes: vec![3],
        blob: vec![4, 5],
        amount: 6,
    };
    let named = rmp_serde::to_vec_named(&value).unwrap();
    assert_eq!(named, rmp_serde::to_vec_named(&twin).unwrap());
    assert_eq!(
        rmp_serde::from_slice::<AttributeCoverage>(&named).unwrap(),
        value
    );
    assert_eq!(
        crate::wire::codec::wire_encode(&value).unwrap(),
        [
            0x81, 0x02, 0x84, 0x00, 0x02, 0x01, 0x91, 0x03, 0x02, 0xc4, 0x02, 0x04, 0x05, 0x03,
            0x06
        ]
    );
    assert_eq!(round_trip(value.clone()), value);
    assert_eq!(round_trip(AttributeCoverage::Unit), AttributeCoverage::Unit);
    assert_eq!(
        round_trip(AttributeCoverage::Newtype(Some(vec![7]))),
        AttributeCoverage::Newtype(Some(vec![7]))
    );
}

#[test]
fn shared_typed_error_contract_for_each_derived_toy() {
    for &(bytes, expected) in typed_error_contract::CASES {
        assert_error::<Recursive>(bytes, expected);
        assert_error::<Adjacent>(bytes, expected);
        assert_error::<AttributeCoverage>(bytes, expected);
    }
    // A unit variant given a non-nil payload; a nil payload is the valid unit form.
    assert_error::<Recursive>(&[0x81, 0x00, 0x01], typed_error_contract::Expected::Decode);
    assert_eq!(
        crate::wire::codec::wire_decode::<Recursive>(&[0x81, 0x00, 0xc0]).unwrap(),
        Recursive::Stop
    );
    assert_error::<Closed>(
        &[0x82, 0x00, 0xc0, 0x01, 0xc0],
        typed_error_contract::Expected::Decode,
    );
    assert_eq!(
        crate::wire::codec::wire_decode::<Permissive>(&[0x82, 0x00, 0xc0, 0x09, 0xc0]).unwrap(),
        Permissive { value: None }
    );
}
