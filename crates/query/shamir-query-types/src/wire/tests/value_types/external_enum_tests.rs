//! Round-trip tests for wire-only external enum mirrors.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind")]
pub enum Source {
    Idle,
    Ready,
    Text(Payload),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Payload {
    text: String,
}

crate::external_enum!(Source => Wire { Idle = 10, Ready = 30, Text = 70 (Payload) });

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum OtherSource {
    Cold,
    Warm,
    Hot,
    Count(Counter),
    Label(Labelled),
}

// Internally tagged newtype payloads must be structs: serde cannot tag a scalar.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Counter {
    n: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Labelled {
    label: String,
}

crate::external_enum!(OtherSource => OtherWire {
    Cold = 5, Warm = 15, Hot = 25, Count = 35 (Counter), Label = 45 (Labelled)
});

fn encode_wire<T: Serialize>(wire: &T) -> Vec<u8> {
    let mut serializer = rmp_serde::Serializer::new(Vec::new());
    wire.serialize(crate::wire::codec::indexed_keys::IndexedKeys(
        &mut serializer,
    ))
    .expect("wire encoding");
    serializer.into_inner()
}

#[test]
fn source_named_values_round_trip_through_wire() {
    let examples = [
        Source::Idle,
        Source::Ready,
        Source::Text(Payload {
            text: "hello".to_owned(),
        }),
    ];
    for source in examples {
        let named = rmp_serde::to_vec_named(&source).expect("named source encoding");
        let decoded_source: Source = rmp_serde::from_slice(&named).expect("named source decode");
        let wire = Wire::from(decoded_source.clone());
        let bytes = encode_wire(&wire);
        let decoded = Wire::decode_strict(&bytes).expect("strict wire decode");
        assert_eq!(Source::from(decoded), decoded_source);
    }
}

#[test]
fn distinct_source_shape_round_trips_through_wire() {
    for source in [
        OtherSource::Cold,
        OtherSource::Warm,
        OtherSource::Hot,
        OtherSource::Count(Counter { n: 42 }),
        OtherSource::Label(Labelled {
            label: "tag".to_owned(),
        }),
    ] {
        let named = rmp_serde::to_vec_named(&source).expect("named source encoding");
        let decoded_source: OtherSource =
            rmp_serde::from_slice(&named).expect("named source decode");
        let wire = OtherWire::from(decoded_source.clone());
        let bytes = encode_wire(&wire);
        let decoded = OtherWire::decode_strict(&bytes).expect("strict wire decode");
        assert_eq!(OtherSource::from(decoded), decoded_source);
    }
}

#[test]
fn numeric_unit_and_payload_wire_bytes_are_pinned() {
    assert_eq!(encode_wire(&Wire::Idle), [0x0a]);
    assert_eq!(
        encode_wire(&Wire::Text(Payload {
            text: "hello".to_owned()
        })),
        [0x81, 0x46, 0x81, 0x00, 0xa5, b'h', b'e', b'l', b'l', b'o']
    );
    assert_eq!(encode_wire(&OtherWire::Hot), [0x19]);
}

#[test]
fn strict_decoder_rejects_invalid_shapes_and_tags() {
    use crate::wire::codec::strict_ids::StrictIdsError;
    let named_nested_field = [0x81, 0x46, 0x81, 0xa4, b't', b'e', b'x', b't', 0xa1, b'x'];
    assert!(Wire::decode_strict(&named_nested_field).is_err());
    let indexed_nested_field = [0x81, 0x46, 0x81, 0x00, 0xa1, b'x'];
    assert!(
        matches!(Wire::decode_strict(&indexed_nested_field), Ok(Wire::Text(Payload { text })) if text == "x")
    );
    // `d0 0a` is the SIGNED int8 marker carrying the VALID id 10 (`Idle`): refused as a marker,
    // not as an unknown id.
    assert!(matches!(
        Wire::decode_strict(&[0xd0, 0x0a]),
        Err(StrictIdsError::InvalidIdentifier)
    ));
    assert!(matches!(Wire::decode_strict(&[0x0a]), Ok(Wire::Idle)));
    assert!(matches!(
        Wire::decode_strict(&[0x81, 0x0a, 0xc0]),
        Ok(Wire::Idle)
    ));
    for invalid_shape in [
        &[0xc0][..],
        &[0xa1, b'x'][..],
        &[0x91, 0x00][..],
        &[0xc3][..],
    ] {
        assert!(matches!(
            Wire::decode_strict(invalid_shape),
            Err(StrictIdsError::InvalidShape)
        ));
    }
    let signed_map_key = [0x81, 0xd0, 0x46, 0x81, 0x00, 0xa1, b'x'];
    assert!(matches!(
        Wire::decode_strict(&signed_map_key),
        Err(StrictIdsError::InvalidIdentifier)
    ));
    let second_entry = [0x82, 0x46, 0x81, 0x00, 0xa1, b'x', 0x0a, 0xc0];
    assert!(matches!(
        Wire::decode_strict(&second_entry),
        Err(StrictIdsError::MultipleEntries)
    ));
    let unknown_unit = [0x63];
    assert!(matches!(
        Wire::decode_strict(&unknown_unit),
        Err(StrictIdsError::InvalidIdentifier)
    ));
    let unknown_payload = [0x81, 0x63, 0xc0];
    assert!(matches!(
        Wire::decode_strict(&unknown_payload),
        Err(StrictIdsError::InvalidIdentifier)
    ));
}

#[test]
fn strict_decoder_rejects_non_map_and_unknown_payload_id() {
    use crate::wire::codec::strict_ids::StrictIdsError;
    assert!(matches!(
        Wire::decode_strict(&[0xc0]),
        Err(StrictIdsError::InvalidShape)
    ));
    assert!(matches!(
        Wire::decode_strict(&[0x81, 0x63, 0xc0]),
        Err(StrictIdsError::InvalidIdentifier)
    ));
}
