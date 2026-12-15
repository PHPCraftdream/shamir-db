use crate::read::{AggregateField, FieldId, IdPath};
use crate::wire::codec::tests::derive::typed_error_contract;
use crate::wire::codec::{wire_decode, wire_encode};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
enum AggregateFieldTwin {
    Field(Vec<u64>),
    All,
}

#[test]
fn aggregate_field_has_exact_named_and_numeric_bytes() {
    let field = AggregateField::Field(IdPath::new(vec![FieldId::new(1).unwrap()]).unwrap());
    let cases = [
        (
            field.clone(),
            AggregateFieldTwin::Field(vec![1]),
            &[0x91, 0x01][..],
            &[0x81, 0x00, 0x91, 0x01][..],
        ),
        (
            AggregateField::All,
            AggregateFieldTwin::All,
            &[0xc0][..],
            &[0x01][..],
        ),
    ];

    for (value, twin, named_golden, numeric_golden) in cases {
        let named = rmp_serde::to_vec_named(&twin).unwrap();
        assert_eq!(named, named_golden);
        assert!(rmp_serde::to_vec_named(&value).is_err());
        assert!(rmp_serde::from_slice::<AggregateField>(&named).is_err());
        assert_eq!(wire_encode(&value).unwrap(), numeric_golden);
        assert_eq!(
            wire_decode::<AggregateField>(numeric_golden).unwrap(),
            value
        );
    }
}

fn assert_error(bytes: &[u8], expected: typed_error_contract::Expected) {
    let error =
        wire_decode::<AggregateField>(bytes).expect_err("invalid bytes unexpectedly decoded");
    assert!(
        typed_error_contract::matches(&error, expected),
        "{bytes:02x?} gave {error:?}, expected {expected:?}"
    );
}

#[test]
fn aggregate_field_has_handwritten_typed_error_cases() {
    assert_error(
        &[0x81, 0x02, 0xc0],
        typed_error_contract::Expected::InvalidIdentifier,
    );
    assert_error(&[0x80], typed_error_contract::Expected::InvalidShape);
    assert_error(&[0xc0], typed_error_contract::Expected::InvalidShape);
    assert_error(
        &[0x81, 0xa1, b'x', 0xc0],
        typed_error_contract::Expected::InvalidIdentifier,
    );
    assert_error(
        &[0x81, 0xd0, 0x01, 0xc0],
        typed_error_contract::Expected::InvalidIdentifier,
    );
    assert_error(&[0x00], typed_error_contract::Expected::InvalidShape);
    assert_error(
        &[0x82, 0x00, 0x91, 0x01, 0x01, 0xc0],
        typed_error_contract::Expected::MultipleEntries,
    );
    assert_error(
        &[0x81, 0x00, 0xa1, b'x'],
        typed_error_contract::Expected::Decode,
    );
    assert_error(&[0x81, 0x00, 0x90], typed_error_contract::Expected::Decode);
    assert_error(&[0x01, 0xff], typed_error_contract::Expected::Decode);
}
