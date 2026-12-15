use crate::read::{FieldId, FieldTarget, IdPath, OutputSlot};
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

#[test]
fn field_targets_use_strict_numeric_wire_shapes() {
    let source = FieldTarget::Source(IdPath::new(vec![FieldId::new(300).unwrap()]).unwrap());
    let output = FieldTarget::Output(OutputSlot(7));
    let identity = FieldTarget::RecordIdentity;

    assert_eq!(wire_encode(&source).unwrap(), [0x91, 0xcd, 0x01, 0x2c]);
    assert_eq!(wire_encode(&output).unwrap(), [0x81, 0x00, 0x07]);
    assert_eq!(wire_encode(&identity).unwrap(), [0x81, 0x01, 0xc0]);
    assert_eq!(
        wire_decode::<FieldTarget>(&[0x91, 0xcd, 0x01, 0x2c]).unwrap(),
        source
    );
    assert_eq!(
        wire_decode::<FieldTarget>(&[0x81, 0x00, 0x07]).unwrap(),
        output
    );
    assert_eq!(
        wire_decode::<FieldTarget>(&[0x81, 0x01, 0xc0]).unwrap(),
        identity
    );
}

#[test]
fn field_targets_refuse_noncanonical_shapes() {
    for bytes in [
        &[0x80][..],       // empty source path
        &[0x91, 0x00][..], // zero field id
        &[0x91, 0xff][..], // signed field id
        &[0x81, 0xa6, b'S', b'o', b'u', b'r', b'c', b'e'][..],
        &[0x81, 0x02, 0xc0][..],             // unknown target id
        &[0x81, 0x00, 0x07, 0x01, 0x00][..], // trailing map member
        &[0x81, 0x01, 0x00][..],             // wrong identity payload
        &[0x81, 0xff, 0x07][..],             // signed target id
    ] {
        assert!(
            wire_decode::<FieldTarget>(bytes).is_err(),
            "accepted {bytes:02x?}"
        );
    }
}
