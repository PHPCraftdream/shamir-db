use crate::read::{FieldId, IdPath};
use crate::wire::codec::{wire_decode, wire_encode};

#[test]
fn field_ids_are_unsigned_nonzero_and_paths_are_arrays() {
    let id = FieldId::new(300).unwrap();
    let path = IdPath::new(vec![id]).unwrap();
    let encoded = wire_encode(&path).unwrap();
    assert_eq!(encoded, [0x91, 0xcd, 0x01, 0x2c]);
    assert_eq!(wire_decode::<IdPath>(&encoded).unwrap(), path);
    assert!(wire_decode::<FieldId>(&[0]).is_err());
    assert!(wire_decode::<IdPath>(&[0x80]).is_err());
    assert!(wire_decode::<IdPath>(&[0xc4, 0x01, 0x01]).is_err());
    assert!(wire_decode::<IdPath>(&[0x91, 0x00]).is_err());
    assert!(wire_decode::<IdPath>(&[0x91, 0xd0, 0x01]).is_err());
    assert!(wire_decode::<IdPath>(&[0x91, 0xa1, b'1']).is_err());
    assert!(wire_decode::<IdPath>(&[0x81, 0x01, 0x02]).is_err());
}
