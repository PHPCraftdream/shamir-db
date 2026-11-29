//! Serializer adapter that substitutes declaration-order ids for struct keys and enum tags.

use rmpv::Value;
use serde::ser::{
    self, Serialize, SerializeMap, SerializeSeq, SerializeStruct, SerializeStructVariant,
    SerializeTuple, SerializeTupleStruct, SerializeTupleVariant, Serializer,
};
use std::io::Cursor;

/// Wraps a serializer and emits numeric struct keys and enum variant indexes.
/// `rename` does not affect declaration order. `flatten` is forwarded unchanged
/// as a dynamic map, so it is unsupported as the indexed outer-field wire form.
pub struct IndexedKeys<S>(pub S);
struct IndexedValue<'a, T: ?Sized>(&'a T);

impl<T: Serialize + ?Sized> Serialize for IndexedValue<'_, T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(IndexedKeys(serializer))
    }
}

/// Wraps sequence and tuple serializers, recursively indexing nested values.
/// `S` is the underlying serializer's sequence/tuple state.
pub struct IndexedSeq<S>(S);
impl<S: SerializeSeq> SerializeSeq for IndexedSeq<S> {
    type Ok = S::Ok;
    type Error = S::Error;
    fn serialize_element<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), S::Error> {
        self.0.serialize_element(&IndexedValue(value))
    }
    fn end(self) -> Result<S::Ok, S::Error> {
        self.0.end()
    }
}
impl<S: SerializeTuple> SerializeTuple for IndexedSeq<S> {
    type Ok = S::Ok;
    type Error = S::Error;
    fn serialize_element<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), S::Error> {
        self.0.serialize_element(&IndexedValue(value))
    }
    fn end(self) -> Result<S::Ok, S::Error> {
        self.0.end()
    }
}
/// Wraps tuple-struct serialization and recursively adapts nested values.
/// `S` is the underlying tuple-struct serializer state.
pub struct IndexedTupleStruct<S>(S);
impl<S: SerializeTupleStruct> SerializeTupleStruct for IndexedTupleStruct<S> {
    type Ok = S::Ok;
    type Error = S::Error;
    fn serialize_field<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), S::Error> {
        self.0.serialize_field(&IndexedValue(value))
    }
    fn end(self) -> Result<S::Ok, S::Error> {
        self.0.end()
    }
}
/// Wraps dynamic maps without changing their keys and adapts nested values.
/// `M` is the underlying map serializer state.
pub struct IndexedMap<M>(M);
impl<M: SerializeMap> SerializeMap for IndexedMap<M> {
    type Ok = M::Ok;
    type Error = M::Error;
    fn serialize_key<T: Serialize + ?Sized>(&mut self, key: &T) -> Result<(), M::Error> {
        self.0.serialize_key(key)
    }
    fn serialize_value<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), M::Error> {
        self.0.serialize_value(&IndexedValue(value))
    }
    fn serialize_entry<K: Serialize + ?Sized, V: Serialize + ?Sized>(
        &mut self,
        key: &K,
        value: &V,
    ) -> Result<(), M::Error> {
        self.0.serialize_entry(key, &IndexedValue(value))
    }
    fn end(self) -> Result<M::Ok, M::Error> {
        self.0.end()
    }
}
/// Writes struct fields under consecutive numeric keys, accounting for skipped fields.
/// `M` is the underlying map serializer state; `next` is the declaration index.
pub struct IndexedStruct<M> {
    map: M,
    next: u64,
}
impl<M: SerializeMap> SerializeStruct for IndexedStruct<M> {
    type Ok = M::Ok;
    type Error = M::Error;
    fn serialize_field<T: Serialize + ?Sized>(
        &mut self,
        _: &'static str,
        value: &T,
    ) -> Result<(), M::Error> {
        let index = self.next;
        self.next += 1;
        self.map.serialize_entry(&index, &IndexedValue(value))
    }
    fn skip_field(&mut self, _: &'static str) -> Result<(), M::Error> {
        self.next += 1;
        Ok(())
    }
    fn end(self) -> Result<M::Ok, M::Error> {
        self.map.end()
    }
}
/// Encodes tuple variants as a one-entry numeric map containing an array payload.
/// `S` is the serializer used to emit the external tag and payload.
pub struct TupleVariant<S> {
    serializer: S,
    index: u32,
    values: Vec<Vec<u8>>,
}
// Tuple-variant payloads use an intermediate MessagePack value to preserve the generic Serializer API.
impl<S: Serializer> SerializeTupleVariant for TupleVariant<S> {
    type Ok = S::Ok;
    type Error = S::Error;
    fn serialize_field<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), S::Error> {
        let value = rmp_serde::to_vec(&IndexedValue(value)).map_err(ser::Error::custom)?;
        self.values.push(value);
        Ok(())
    }
    fn end(self) -> Result<S::Ok, S::Error> {
        let values = self
            .values
            .iter()
            .map(|bytes| {
                rmpv::decode::read_value(&mut Cursor::new(bytes)).map_err(ser::Error::custom)
            })
            .collect::<Result<Vec<Value>, S::Error>>()?;
        let payload = Value::Array(values);
        let mut map = self.serializer.serialize_map(Some(1))?;
        map.serialize_entry(&self.index, &payload)?;
        map.end()
    }
}
/// Encodes struct variants as a one-entry numeric map containing indexed fields.
/// `S` is the serializer used to emit the external tag and payload.
pub struct IndexedStructVariant<S> {
    serializer: S,
    index: u32,
    fields: Vec<(u64, Value)>,
    next: u64,
}
impl<S: Serializer> SerializeStructVariant for IndexedStructVariant<S> {
    type Ok = S::Ok;
    type Error = S::Error;
    fn serialize_field<T: Serialize + ?Sized>(
        &mut self,
        _: &'static str,
        value: &T,
    ) -> Result<(), S::Error> {
        let key = self.next;
        self.next += 1;
        let encoded = rmp_serde::to_vec(&IndexedValue(value)).map_err(ser::Error::custom)?;
        let value = rmpv::decode::read_value(&mut Cursor::new(encoded.as_slice()))
            .map_err(ser::Error::custom)?;
        self.fields.push((key, value));
        Ok(())
    }
    fn skip_field(&mut self, _: &'static str) -> Result<(), S::Error> {
        self.next += 1;
        Ok(())
    }
    fn end(self) -> Result<S::Ok, S::Error> {
        let payload = Value::Map(
            self.fields
                .into_iter()
                .map(|(k, v)| (Value::from(k), v))
                .collect(),
        );
        let mut map = self.serializer.serialize_map(Some(1))?;
        map.serialize_entry(&self.index, &payload)?;
        map.end()
    }
}

impl<S: Serializer> Serializer for IndexedKeys<S> {
    type Ok = S::Ok;
    type Error = S::Error;
    type SerializeSeq = IndexedSeq<S::SerializeSeq>;
    type SerializeTuple = IndexedSeq<S::SerializeTuple>;
    type SerializeTupleStruct = IndexedTupleStruct<S::SerializeTupleStruct>;
    type SerializeTupleVariant = TupleVariant<S>;
    type SerializeMap = IndexedMap<S::SerializeMap>;
    type SerializeStruct = IndexedStruct<S::SerializeMap>;
    type SerializeStructVariant = IndexedStructVariant<S>;
    fn serialize_bool(self, v: bool) -> Result<S::Ok, S::Error> {
        self.0.serialize_bool(v)
    }
    fn serialize_i8(self, v: i8) -> Result<S::Ok, S::Error> {
        self.0.serialize_i8(v)
    }
    fn serialize_i16(self, v: i16) -> Result<S::Ok, S::Error> {
        self.0.serialize_i16(v)
    }
    fn serialize_i32(self, v: i32) -> Result<S::Ok, S::Error> {
        self.0.serialize_i32(v)
    }
    fn serialize_i64(self, v: i64) -> Result<S::Ok, S::Error> {
        self.0.serialize_i64(v)
    }
    fn serialize_i128(self, v: i128) -> Result<S::Ok, S::Error> {
        self.0.serialize_i128(v)
    }
    fn serialize_u8(self, v: u8) -> Result<S::Ok, S::Error> {
        self.0.serialize_u8(v)
    }
    fn serialize_u16(self, v: u16) -> Result<S::Ok, S::Error> {
        self.0.serialize_u16(v)
    }
    fn serialize_u32(self, v: u32) -> Result<S::Ok, S::Error> {
        self.0.serialize_u32(v)
    }
    fn serialize_u64(self, v: u64) -> Result<S::Ok, S::Error> {
        self.0.serialize_u64(v)
    }
    fn serialize_u128(self, v: u128) -> Result<S::Ok, S::Error> {
        self.0.serialize_u128(v)
    }
    fn serialize_f32(self, v: f32) -> Result<S::Ok, S::Error> {
        self.0.serialize_f32(v)
    }
    fn serialize_f64(self, v: f64) -> Result<S::Ok, S::Error> {
        self.0.serialize_f64(v)
    }
    fn serialize_char(self, v: char) -> Result<S::Ok, S::Error> {
        self.0.serialize_char(v)
    }
    fn serialize_str(self, v: &str) -> Result<S::Ok, S::Error> {
        self.0.serialize_str(v)
    }
    fn serialize_bytes(self, v: &[u8]) -> Result<S::Ok, S::Error> {
        self.0.serialize_bytes(v)
    }
    fn serialize_none(self) -> Result<S::Ok, S::Error> {
        self.0.serialize_none()
    }
    fn serialize_some<T: Serialize + ?Sized>(self, v: &T) -> Result<S::Ok, S::Error> {
        self.0.serialize_some(&IndexedValue(v))
    }
    fn serialize_unit(self) -> Result<S::Ok, S::Error> {
        self.0.serialize_unit()
    }
    fn serialize_unit_struct(self, n: &'static str) -> Result<S::Ok, S::Error> {
        self.0.serialize_unit_struct(n)
    }
    fn serialize_newtype_struct<T: Serialize + ?Sized>(
        self,
        n: &'static str,
        v: &T,
    ) -> Result<S::Ok, S::Error> {
        self.0.serialize_newtype_struct(n, &IndexedValue(v))
    }
    fn serialize_seq(self, n: Option<usize>) -> Result<Self::SerializeSeq, S::Error> {
        Ok(IndexedSeq(self.0.serialize_seq(n)?))
    }
    fn serialize_tuple(self, n: usize) -> Result<Self::SerializeTuple, S::Error> {
        Ok(IndexedSeq(self.0.serialize_tuple(n)?))
    }
    fn serialize_tuple_struct(
        self,
        n: &'static str,
        l: usize,
    ) -> Result<Self::SerializeTupleStruct, S::Error> {
        Ok(IndexedTupleStruct(self.0.serialize_tuple_struct(n, l)?))
    }
    fn serialize_map(self, n: Option<usize>) -> Result<Self::SerializeMap, S::Error> {
        Ok(IndexedMap(self.0.serialize_map(n)?))
    }
    fn serialize_struct(
        self,
        _: &'static str,
        len: usize,
    ) -> Result<Self::SerializeStruct, S::Error> {
        Ok(IndexedStruct {
            map: self.0.serialize_map(Some(len))?,
            next: 0,
        })
    }
    fn serialize_unit_variant(
        self,
        _: &'static str,
        index: u32,
        _: &'static str,
    ) -> Result<S::Ok, S::Error> {
        self.0.serialize_u32(index)
    }
    fn serialize_newtype_variant<T: Serialize + ?Sized>(
        self,
        _: &'static str,
        index: u32,
        _: &'static str,
        value: &T,
    ) -> Result<S::Ok, S::Error> {
        let mut map = self.0.serialize_map(Some(1))?;
        map.serialize_entry(&index, &IndexedValue(value))?;
        map.end()
    }
    fn serialize_tuple_variant(
        self,
        _: &'static str,
        index: u32,
        _: &'static str,
        len: usize,
    ) -> Result<Self::SerializeTupleVariant, S::Error> {
        Ok(TupleVariant {
            serializer: self.0,
            index,
            values: Vec::with_capacity(len),
        })
    }
    fn serialize_struct_variant(
        self,
        _: &'static str,
        index: u32,
        _: &'static str,
        len: usize,
    ) -> Result<Self::SerializeStructVariant, S::Error> {
        Ok(IndexedStructVariant {
            serializer: self.0,
            index,
            fields: Vec::with_capacity(len),
            next: 0,
        })
    }
    fn is_human_readable(&self) -> bool {
        self.0.is_human_readable()
    }
}
