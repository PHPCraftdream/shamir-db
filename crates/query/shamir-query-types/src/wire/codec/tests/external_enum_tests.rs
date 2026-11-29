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
