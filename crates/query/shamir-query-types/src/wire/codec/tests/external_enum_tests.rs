use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind")]
enum Source {
    Empty,
    Data(Data),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Data {
    value: u8,
}

crate::external_enum!(Source => Wire { Empty = 4, Data = 9 (Data) });

#[test]
fn generated_enum_rejects_named_entry_points_outside_wire_mode() {
    let encode_error = rmp_serde::to_vec_named(&Wire::Empty).unwrap_err();
    assert_eq!(
        encode_error.to_string(),
        crate::wire::codec::external_enum::EXTERNAL_ENUM_OUTSIDE_WIRE_MODE
    );

    let named_payload = [
        0x81, 0xa4, b'k', b'i', b'n', b'd', 0xa5, b'E', b'm', b'p', b't', b'y',
    ];
    let decode_error = rmp_serde::from_slice::<Wire>(&named_payload).unwrap_err();
    assert_eq!(
        decode_error.to_string(),
        crate::wire::codec::external_enum::EXTERNAL_ENUM_OUTSIDE_WIRE_MODE
    );
}

#[test]
fn generated_enum_streams_through_entry_points_without_nested_adapter_wrappers() {
    for source in [Source::Empty, Source::Data(Data { value: 5 })] {
        let wire = Wire::from(source.clone());
        let bytes = crate::wire::codec::wire_encode(&wire).unwrap();
        assert_eq!(
            crate::wire::codec::wire_decode::<Wire>(&bytes).unwrap(),
            wire
        );
        assert_eq!(Source::from(wire), source);
    }
    assert_eq!(
        crate::wire::codec::wire_encode(&Wire::Empty).unwrap(),
        [0x04]
    );
    assert_eq!(
        crate::wire::codec::wire_encode(&Wire::Data(Data { value: 5 })).unwrap(),
        [0x81, 0x09, 0x81, 0x00, 0x05]
    );
}
