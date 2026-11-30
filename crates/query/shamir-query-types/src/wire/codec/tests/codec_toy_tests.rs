use serde::de::{MapAccess, Visitor};
use serde::ser::{SerializeMap, SerializeTupleVariant};
use serde::{Deserialize, Serialize};
use std::fmt;

use crate::wire::codec::{is_wire_mode, wire_decode, wire_encode};

struct Index(u64);
impl<'de> Deserialize<'de> for Index {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct IndexVisitor;
        impl<'de> Visitor<'de> for IndexVisitor {
            type Value = Index;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an unsigned index")
            }
            fn visit_u8<E: serde::de::Error>(self, value: u8) -> Result<Index, E> {
                Ok(Index(u64::from(value)))
            }
            fn visit_u16<E: serde::de::Error>(self, value: u16) -> Result<Index, E> {
                Ok(Index(u64::from(value)))
            }
            fn visit_u32<E: serde::de::Error>(self, value: u32) -> Result<Index, E> {
                Ok(Index(u64::from(value)))
            }
            fn visit_u64<E: serde::de::Error>(self, value: u64) -> Result<Index, E> {
                Ok(Index(value))
            }
        }
        deserializer.deserialize_identifier(IndexVisitor)
    }
}

fn serialize_payload<S: serde::Serializer, T: Serialize + ?Sized>(
    serializer: S,
    id: u64,
    payload: &T,
) -> Result<S::Ok, S::Error> {
    let mut map = serializer.serialize_map(Some(1))?;
    map.serialize_entry(&id, payload)?;
    map.end()
}

fn check_one_entry<'de, A: MapAccess<'de>>(map: &mut A) -> Result<(), A::Error> {
    if map.next_key::<serde::de::IgnoredAny>()?.is_some() {
        return Err(serde::de::Error::custom("more than one enum entry"));
    }
    Ok(())
}

fn deserialize_number<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<u8, D::Error> {
    u8::deserialize(deserializer)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(remote = "Self", tag = "op", deny_unknown_fields)]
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
        #[serde(deserialize_with = "deserialize_number")]
        amount: u8,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", deny_unknown_fields)]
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
        #[serde(deserialize_with = "deserialize_number")]
        amount: u8,
    },
}

fn recursive_twin(value: &Recursive) -> RecursiveTwin {
    match value {
        Recursive::Stop => RecursiveTwin::Stop,
        Recursive::Wrap { inner } => RecursiveTwin::Wrap {
            inner: Box::new(recursive_twin(inner)),
        },
        Recursive::Pair {
            left,
            children,
            count,
            note,
            amount,
        } => RecursiveTwin::Pair {
            left: Box::new(recursive_twin(left)),
            children: children.iter().map(recursive_twin).collect(),
            count: *count,
            note: note.clone(),
            amount: *amount,
        },
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PairPayload {
    left: Box<Recursive>,
    children: Vec<Recursive>,
    #[serde(default)]
    count: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    note: Option<String>,
    #[serde(deserialize_with = "deserialize_number")]
    amount: u8,
}

// A newtype variant holding `Box<Self>` inside an internally tagged enum makes serde wrap the
// serializer once per level (`TaggedSerializer<TaggedSerializer<..>>`), which never terminates at
// compile time (E0275). The self-recursive member is therefore a struct variant.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WrapPayload {
    inner: Box<Recursive>,
}

impl Serialize for Recursive {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if !is_wire_mode() {
            return Recursive::serialize(self, serializer);
        }
        match self {
            Self::Stop => serializer.serialize_u64(0),
            Self::Wrap { inner } => serialize_payload(
                serializer,
                1,
                &WrapPayload {
                    inner: inner.clone(),
                },
            ),
            Self::Pair {
                left,
                children,
                count,
                note,
                amount,
            } => serialize_payload(
                serializer,
                2,
                &PairPayload {
                    left: left.clone(),
                    children: children.clone(),
                    count: *count,
                    note: note.clone(),
                    amount: *amount,
                },
            ),
        }
    }
}

impl<'de> Deserialize<'de> for Recursive {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        if !is_wire_mode() {
            return Recursive::deserialize(deserializer);
        }
        struct RecursiveVisitor;
        impl RecursiveVisitor {
            fn construct<'de, A: MapAccess<'de>>(
                id: u64,
                map: &mut A,
            ) -> Result<Recursive, A::Error> {
                match id {
                    0 => map.next_value::<()>().map(|()| Recursive::Stop),
                    1 => map
                        .next_value::<WrapPayload>()
                        .map(|payload| Recursive::Wrap {
                            inner: payload.inner,
                        }),
                    2 => map.next_value::<PairPayload>().map(|p| Recursive::Pair {
                        left: p.left,
                        children: p.children,
                        count: p.count,
                        note: p.note,
                        amount: p.amount,
                    }),
                    _ => Err(serde::de::Error::custom("unknown Recursive variant")),
                }
            }
        }
        impl<'de> Visitor<'de> for RecursiveVisitor {
            type Value = Recursive;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an indexed Recursive enum")
            }
            fn visit_u64<E: serde::de::Error>(self, id: u64) -> Result<Recursive, E> {
                if id == 0 {
                    Ok(Recursive::Stop)
                } else {
                    Err(E::custom("unknown Recursive variant"))
                }
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Recursive, A::Error> {
                let id = map
                    .next_key::<Index>()?
                    .ok_or_else(|| serde::de::Error::custom("missing variant id"))?
                    .0;
                let value = Self::construct(id, &mut map)?;
                check_one_entry(&mut map)?;
                Ok(value)
            }
        }
        deserializer.deserialize_any(RecursiveVisitor)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(remote = "Self", tag = "kind", content = "value", deny_unknown_fields)]
enum Adjacent {
    Unit,
    Value(u8),
    Named { text: String },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", deny_unknown_fields)]
enum AdjacentTwin {
    Unit,
    Value(u8),
    Named { text: String },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct AdjacentNamedPayload {
    text: String,
}

impl Serialize for Adjacent {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if !is_wire_mode() {
            return Adjacent::serialize(self, serializer);
        }
        match self {
            Self::Unit => serializer.serialize_u64(0),
            Self::Value(value) => serialize_payload(serializer, 1, value),
            Self::Named { text } => {
                serialize_payload(serializer, 2, &AdjacentNamedPayload { text: text.clone() })
            }
        }
    }
}

impl<'de> Deserialize<'de> for Adjacent {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        if !is_wire_mode() {
            return Adjacent::deserialize(deserializer);
        }
        struct AdjacentVisitor;
        impl<'de> Visitor<'de> for AdjacentVisitor {
            type Value = Adjacent;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an indexed Adjacent enum")
            }
            fn visit_u64<E: serde::de::Error>(self, id: u64) -> Result<Adjacent, E> {
                if id == 0 {
                    Ok(Adjacent::Unit)
                } else {
                    Err(E::custom("unknown Adjacent variant"))
                }
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Adjacent, A::Error> {
                let id = map
                    .next_key::<Index>()?
                    .ok_or_else(|| serde::de::Error::custom("missing variant id"))?
                    .0;
                let value = match id {
                    0 => map.next_value::<()>().map(|()| Adjacent::Unit),
                    1 => map.next_value().map(Adjacent::Value),
                    2 => map
                        .next_value::<AdjacentNamedPayload>()
                        .map(|p| Adjacent::Named { text: p.text }),
                    _ => Err(serde::de::Error::custom("unknown Adjacent variant")),
                }?;
                check_one_entry(&mut map)?;
                Ok(value)
            }
        }
        deserializer.deserialize_any(AdjacentVisitor)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(remote = "Self", untagged)]
enum Leaf {
    Number(u8),
    Text(String),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
enum LeafTwin {
    Number(u8),
    Text(String),
}

impl Serialize for Leaf {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if !is_wire_mode() {
            return Leaf::serialize(self, serializer);
        }
        match self {
            Self::Number(value) => serialize_payload(serializer, 0, value),
            Self::Text(value) => serialize_payload(serializer, 1, value),
        }
    }
}

impl<'de> Deserialize<'de> for Leaf {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        if !is_wire_mode() {
            return Leaf::deserialize(deserializer);
        }
        struct LeafVisitor;
        impl<'de> Visitor<'de> for LeafVisitor {
            type Value = Leaf;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an indexed Leaf enum")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Leaf, A::Error> {
                let id = map
                    .next_key::<Index>()?
                    .ok_or_else(|| serde::de::Error::custom("missing variant id"))?
                    .0;
                let value = match id {
                    0 => map.next_value().map(Leaf::Number),
                    1 => map.next_value().map(Leaf::Text),
                    _ => Err(serde::de::Error::custom("unknown Leaf variant")),
                }?;
                check_one_entry(&mut map)?;
                Ok(value)
            }
        }
        deserializer.deserialize_any(LeafVisitor)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct NestedOption {
    values: Option<Vec<Option<u8>>>,
    maybe: Option<u8>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct NestedOptionTwin {
    values: Option<Vec<Option<u8>>>,
    maybe: Option<u8>,
}

fn round_trip<T>(value: T) -> T
where
    T: Serialize + for<'de> Deserialize<'de> + PartialEq + fmt::Debug,
{
    let bytes = wire_encode(&value).unwrap();
    let decoded = wire_decode(&bytes).unwrap();
    assert_eq!(decoded, value);
    decoded
}

#[test]
fn recursive_tagged_enum_matches_named_twin_and_exact_numeric_oracles() {
    let examples = [
        (Recursive::Stop, vec![0x00]),
        (
            Recursive::Wrap {
                inner: Box::new(Recursive::Stop),
            },
            vec![0x81, 0x01, 0x81, 0x00, 0x00],
        ),
        (
            Recursive::Pair {
                left: Box::new(Recursive::Stop),
                children: vec![Recursive::Wrap {
                    inner: Box::new(Recursive::Stop),
                }],
                count: 3,
                note: None,
                amount: 4,
            },
            vec![
                0x81, 0x02, 0x84, 0x00, 0x00, 0x01, 0x91, 0x81, 0x01, 0x81, 0x00, 0x00, 0x02, 0x03,
                0x04, 0x04,
            ],
        ),
        (
            Recursive::Pair {
                left: Box::new(Recursive::Stop),
                children: vec![Recursive::Wrap {
                    inner: Box::new(Recursive::Stop),
                }],
                count: 3,
                note: Some("x".into()),
                amount: 4,
            },
            vec![
                0x81, 0x02, 0x85, 0x00, 0x00, 0x01, 0x91, 0x81, 0x01, 0x81, 0x00, 0x00, 0x02, 0x03,
                0x03, 0xa1, b'x', 0x04, 0x04,
            ],
        ),
    ];
    for (value, expected) in examples {
        let twin = recursive_twin(&value);
        let named = rmp_serde::to_vec_named(&value).unwrap();
        assert_eq!(named, rmp_serde::to_vec_named(&twin).unwrap());
        let decoded: Recursive = rmp_serde::from_slice(&named).unwrap();
        assert_eq!(decoded, value);
        assert_eq!(wire_encode(&value).unwrap(), expected);
        assert_eq!(round_trip(value.clone()), decoded);
        // The derive-only twin has no wire-mode impl: it reads back only its own named form.
        assert_eq!(
            rmp_serde::from_slice::<RecursiveTwin>(&rmp_serde::to_vec_named(&twin).unwrap())
                .unwrap(),
            twin
        );
    }

    let mut deep = Recursive::Stop;
    for _ in 0..8 {
        deep = Recursive::Wrap {
            inner: Box::new(deep),
        };
    }
    assert_eq!(round_trip(deep.clone()), deep);
}

#[test]
fn recursive_enum_rejects_invalid_wire_shapes_and_ids() {
    for bytes in [
        &[0xc0][..],
        &[0x80][..],
        &[0x82, 0x00, 0xc0, 0x01, 0xc0][..],
        &[0x82, 0x00, 0xc0, 0x00, 0xc0][..],
        &[0x81, 0x63, 0xc0][..],
        &[0x81, 0x01, 0xa1, b'x', 0x07][..],
        &[0x81, 0xa1, b'x', 0xc0][..],
        &[0x81, 0x02, 0x81, 0xa1, b'x', 0x00][..],
        &[0x81, 0x02, 0x82, 0x00, 0xa1, b'x', 0x01, 0xc0][..],
        &[0x81, 0xd0, 0x00, 0xc0][..],
    ] {
        assert!(
            wire_decode::<Recursive>(bytes).is_err(),
            "accepted {bytes:02x?}"
        );
    }
    let defaulted = [0x81, 0x02, 0x83, 0x00, 0x00, 0x01, 0x90, 0x04, 0x04];
    assert_eq!(
        wire_decode::<Recursive>(&defaulted).unwrap(),
        Recursive::Pair {
            left: Box::new(Recursive::Stop),
            children: Vec::new(),
            count: 0,
            note: None,
            amount: 4,
        }
    );
    let unknown_numeric_field = [
        0x81, 0x02, 0x84, 0x00, 0x00, 0x01, 0x90, 0x04, 0x04, 0x05, 0xc0,
    ];
    assert!(wire_decode::<Recursive>(&unknown_numeric_field).is_err());
}

#[test]
fn adjacent_enum_matches_named_twin_and_exact_numeric_oracles() {
    let examples = [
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
    ];
    for (value, twin, expected) in examples {
        let named = rmp_serde::to_vec_named(&value).unwrap();
        assert_eq!(named, rmp_serde::to_vec_named(&twin).unwrap());
        assert_eq!(rmp_serde::from_slice::<Adjacent>(&named).unwrap(), value);
        assert_eq!(wire_encode(&value).unwrap(), expected);
        assert_eq!(round_trip(value.clone()), value);
    }
}

#[test]
fn adjacent_enum_rejects_invalid_wire_shapes_and_ids() {
    for bytes in [
        &[0xc0][..],
        &[0x82, 0x00, 0xc0, 0x01, 0x07][..],
        &[0x81, 0x63, 0xc0][..],
        &[0x81, 0x01, 0xa1, b'x', 0x07][..],
        &[0x81, 0x02, 0x80][..],
        &[0x81, 0x02, 0x81, 0xa1, b'x', 0x00][..],
        &[0x81, 0xa1, b'x', 0x07][..],
        &[0x81, 0xd0, 0x01, 0x07][..],
    ] {
        assert!(
            wire_decode::<Adjacent>(bytes).is_err(),
            "accepted {bytes:02x?}"
        );
    }
}

#[test]
fn untagged_leaf_has_explicit_ids_instead_of_shape_retry() {
    let number = Leaf::Number(7);
    let number_twin = LeafTwin::Number(7);
    let text = Leaf::Text("x".into());
    let text_twin = LeafTwin::Text("x".into());
    for (value, twin, expected) in [
        (&number, &number_twin, &[0x81, 0x00, 0x07][..]),
        (&text, &text_twin, &[0x81, 0x01, 0xa1, b'x'][..]),
    ] {
        assert_eq!(
            rmp_serde::to_vec_named(value).unwrap(),
            rmp_serde::to_vec_named(twin).unwrap()
        );
        assert_eq!(wire_encode(value).unwrap(), expected);
        assert_eq!(wire_decode::<Leaf>(expected).unwrap(), value.clone());
        let twin_bytes = rmp_serde::to_vec(value).unwrap();
        assert_eq!(twin_bytes, rmp_serde::to_vec(twin).unwrap());
    }
    for bytes in [
        &[0x07][..],
        &[0x81, 0x63, 0xc0][..],
        &[0x82, 0x00, 0x07, 0x01, 0xa1, b'x'][..],
        &[0x81, 0x00, 0xa1, b'x'][..],
        &[0x81, 0xd0, 0x00, 0x07][..],
        &[0x81, 0xa1, b'x', 0x07][..],
    ] {
        assert!(wire_decode::<Leaf>(bytes).is_err(), "accepted {bytes:02x?}");
    }
}

#[test]
fn nested_option_struct_matches_derived_twin_and_exact_bytes() {
    let value = NestedOption {
        values: Some(vec![Some(7), None]),
        maybe: Some(3),
    };
    let twin = NestedOptionTwin {
        values: value.values.clone(),
        maybe: value.maybe,
    };
    let named = rmp_serde::to_vec_named(&value).unwrap();
    assert_eq!(named, rmp_serde::to_vec_named(&twin).unwrap());
    assert_eq!(
        wire_encode(&value).unwrap(),
        [0x82, 0x00, 0x92, 0x07, 0xc0, 0x01, 0x03]
    );
    assert_eq!(round_trip(value.clone()), value);
    let absent = NestedOption {
        values: None,
        maybe: None,
    };
    let absent_twin = NestedOptionTwin {
        values: None,
        maybe: None,
    };
    assert_eq!(
        rmp_serde::to_vec_named(&absent).unwrap(),
        rmp_serde::to_vec_named(&absent_twin).unwrap()
    );
    assert_eq!(
        wire_encode(&absent).unwrap(),
        [0x82, 0x00, 0xc0, 0x01, 0xc0]
    );
    assert_eq!(round_trip(absent.clone()), absent);
    let permissive_unknown_field = [0x83, 0x00, 0xc0, 0x01, 0xc0, 0x09, 0xc0];
    assert_eq!(
        wire_decode::<NestedOption>(&permissive_unknown_field).unwrap(),
        NestedOption {
            values: None,
            maybe: None
        }
    );
    for invalid in [
        &[0xc0][..],
        &[0x82, 0x00, 0xc0, 0x00, 0xc0][..],
        &[0x81, 0xd0, 0x00, 0xc0][..],
        &[0x81, 0x00, 0x07][..],
        &[0x81, 0xa1, b'x', 0xc0][..],
    ] {
        assert!(wire_decode::<NestedOption>(invalid).is_err());
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(remote = "Self")]
enum RecursiveCapture {
    Leaf,
    Branch(Box<RecursiveCapture>, u8),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
enum RecursiveCaptureTwin {
    Leaf,
    Branch(Box<RecursiveCaptureTwin>, u8),
}

impl Serialize for RecursiveCapture {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if !is_wire_mode() {
            return RecursiveCapture::serialize(self, serializer);
        }
        match self {
            Self::Leaf => serializer.serialize_u64(0),
            Self::Branch(child, value) => {
                let mut variant =
                    serializer.serialize_tuple_variant("RecursiveCapture", 1, "Branch", 2)?;
                variant.serialize_field(child.as_ref())?;
                variant.serialize_field(value)?;
                variant.end()
            }
        }
    }
}

impl<'de> Deserialize<'de> for RecursiveCapture {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        if !is_wire_mode() {
            return RecursiveCapture::deserialize(deserializer);
        }
        struct CaptureVisitor;
        impl<'de> Visitor<'de> for CaptureVisitor {
            type Value = RecursiveCapture;
            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("an indexed RecursiveCapture enum")
            }
            fn visit_u64<E: serde::de::Error>(self, id: u64) -> Result<Self::Value, E> {
                if id == 0 {
                    Ok(RecursiveCapture::Leaf)
                } else {
                    Err(E::custom("unknown RecursiveCapture variant"))
                }
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let id = map
                    .next_key::<Index>()?
                    .ok_or_else(|| serde::de::Error::custom("missing variant id"))?
                    .0;
                let value = match id {
                    1 => map
                        .next_value::<(RecursiveCapture, u8)>()
                        .map(|(child, value)| RecursiveCapture::Branch(Box::new(child), value)),
                    _ => Err(serde::de::Error::custom("unknown RecursiveCapture variant")),
                }?;
                check_one_entry(&mut map)?;
                Ok(value)
            }
        }
        deserializer.deserialize_any(CaptureVisitor)
    }
}

fn recursive_capture_twin(value: &RecursiveCapture) -> RecursiveCaptureTwin {
    match value {
        RecursiveCapture::Leaf => RecursiveCaptureTwin::Leaf,
        RecursiveCapture::Branch(child, number) => {
            RecursiveCaptureTwin::Branch(Box::new(recursive_capture_twin(child)), *number)
        }
    }
}

#[test]
fn nested_variant_capture_restarts_adapter_inside_recursive_wire_call() {
    let shallow = RecursiveCapture::Branch(Box::new(RecursiveCapture::Leaf), 7);
    let twin = recursive_capture_twin(&shallow);
    assert_eq!(
        rmp_serde::to_vec_named(&shallow).unwrap(),
        rmp_serde::to_vec_named(&twin).unwrap()
    );
    assert_eq!(
        wire_encode(&shallow).unwrap(),
        [0x81, 0x01, 0x92, 0x00, 0x07]
    );
    assert_eq!(
        wire_decode::<RecursiveCapture>(&wire_encode(&shallow).unwrap()).unwrap(),
        shallow
    );
    let mut deep = RecursiveCapture::Leaf;
    for _ in 0..8 {
        deep = RecursiveCapture::Branch(Box::new(deep), 7);
    }
    let bytes = wire_encode(&deep).unwrap();
    assert_eq!(wire_decode::<RecursiveCapture>(&bytes).unwrap(), deep);
    for bytes in [
        &[0xc0][..],
        &[0x82, 0x00, 0xc0, 0x00, 0xc0][..],
        &[0x81, 0xd0, 0x01, 0x92, 0x00, 0x07][..],
        &[0x81, 0x63, 0xc0][..],
        &[0x81, 0xa1, b'x', 0xc0][..],
        &[0x81, 0x01, 0x91, 0x00][..],
    ] {
        assert!(wire_decode::<RecursiveCapture>(bytes).is_err());
    }
}
