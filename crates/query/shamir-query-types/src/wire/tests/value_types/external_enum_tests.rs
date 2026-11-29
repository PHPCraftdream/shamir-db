//! Round-trip tests for the declarative external-enum mirror.

use serde::{Deserialize, Serialize};

crate::external_enum!(pub enum Source => Wire { Idle = 0, Text = 1 (Payload) });

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Payload {
    text: String,
}

#[test]
fn source_named_form_converts_to_numeric_wire_and_back() {
    for source in [
        Source::Idle,
        Source::Text(Payload {
            text: "hello".to_owned(),
        }),
    ] {
        let named = rmp_serde::to_vec_named(&source).expect("named source encoding");
        let decoded_source: Source = rmp_serde::from_slice(&named).expect("named source decode");
        let wire = Wire::from(decoded_source.clone());
        let mut serializer = rmp_serde::Serializer::new(Vec::new());
        wire.serialize(crate::wire::codec::indexed_keys::IndexedKeys(
            &mut serializer,
        ))
        .expect("wire encoding");
        let bytes = serializer.into_inner();
        let decoded = Wire::decode_strict(&bytes).expect("strict wire decode");
        let source_back = Source::from(decoded);
        assert_eq!(source_back, decoded_source);
    }
}

#[test]
fn strict_wire_decode_rejects_named_and_signed_tags() {
    let named = [
        0x81, 0xa4, b'T', b'e', b'x', b't', 0x81, 0xa4, b't', b'e', b'x', b't', 0xa1, b'x',
    ];
    assert!(matches!(
        Wire::decode_strict(&named),
        Err(crate::wire::codec::strict_ids::StrictIdsError::InvalidIdentifier)
    ));
    let signed = [0xd0, 0x00];
    assert!(matches!(
        Wire::decode_strict(&signed),
        Err(crate::wire::codec::strict_ids::StrictIdsError::InvalidIdentifier)
    ));
    let signed_valid = [0xd0, 0x01];
    assert!(matches!(
        Wire::decode_strict(&signed_valid),
        Err(crate::wire::codec::strict_ids::StrictIdsError::InvalidIdentifier)
    ));
    let signed_out_of_range = [0xd0, 0xff];
    assert!(matches!(
        Wire::decode_strict(&signed_out_of_range),
        Err(crate::wire::codec::strict_ids::StrictIdsError::InvalidIdentifier)
    ));
    let second_entry = [0x82, 0x01, 0x81, 0x00, 0xa1, b'x', 0x00, 0xc0];
    assert!(matches!(
        Wire::decode_strict(&second_entry),
        Err(crate::wire::codec::strict_ids::StrictIdsError::MultipleEntries)
    ));
    let non_map_payload = [0xc0];
    assert!(matches!(
        Wire::decode_strict(&non_map_payload),
        Err(crate::wire::codec::strict_ids::StrictIdsError::InvalidShape)
    ));
}
