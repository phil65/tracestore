//! Between our types and jq's values.

use std::io::Write;

use bytes::Bytes;
use jaq_json::{Map, Num, Val};
use serde::ser::{Error as _, Impossible, SerializeMap, SerializeSeq, SerializeStruct};
use serde::{Serialize, Serializer};
use serde_json::Error;
use serde_json::value::RawValue;

/// More levels than a JSON parser takes.
const DEPTH: usize = 128;

/// The value for what `Serialize` gives, in one step: no JSON text in between.
pub(crate) fn value(from: &impl Serialize) -> Result<Val, Error> {
    from.serialize(ToValue)
}

struct ToValue;

type Never = Impossible<Val, Error>;

fn unused<T>() -> Result<T, Error> {
    Err(Error::custom("none of the types has this"))
}

impl Serializer for ToValue {
    type Ok = Val;
    type Error = Error;
    type SerializeSeq = Items;
    type SerializeTuple = Never;
    type SerializeTupleStruct = Never;
    type SerializeTupleVariant = Never;
    type SerializeMap = Fields;
    type SerializeStruct = Fields;
    type SerializeStructVariant = Never;

    fn serialize_bool(self, v: bool) -> Result<Val, Error> {
        Ok(Val::Bool(v))
    }
    fn serialize_i8(self, v: i8) -> Result<Val, Error> {
        self.serialize_i64(v.into())
    }
    fn serialize_i16(self, v: i16) -> Result<Val, Error> {
        self.serialize_i64(v.into())
    }
    fn serialize_i32(self, v: i32) -> Result<Val, Error> {
        self.serialize_i64(v.into())
    }
    fn serialize_i64(self, v: i64) -> Result<Val, Error> {
        Ok(Val::Num(Num::from_integral(v)))
    }
    fn serialize_u8(self, v: u8) -> Result<Val, Error> {
        self.serialize_u64(v.into())
    }
    fn serialize_u16(self, v: u16) -> Result<Val, Error> {
        self.serialize_u64(v.into())
    }
    fn serialize_u32(self, v: u32) -> Result<Val, Error> {
        self.serialize_u64(v.into())
    }
    fn serialize_u64(self, v: u64) -> Result<Val, Error> {
        Ok(Val::Num(Num::from_integral(v)))
    }
    fn serialize_f32(self, v: f32) -> Result<Val, Error> {
        self.serialize_f64(v.into())
    }
    fn serialize_f64(self, v: f64) -> Result<Val, Error> {
        Ok(Val::Num(Num::Float(v)))
    }
    fn serialize_char(self, v: char) -> Result<Val, Error> {
        self.serialize_str(v.encode_utf8(&mut [0; 4]))
    }
    fn serialize_str(self, v: &str) -> Result<Val, Error> {
        Ok(Val::utf8_str(Bytes::copy_from_slice(v.as_bytes())))
    }
    fn serialize_bytes(self, v: &[u8]) -> Result<Val, Error> {
        Ok(Val::byte_str(Bytes::copy_from_slice(v)))
    }
    fn serialize_none(self) -> Result<Val, Error> {
        Ok(Val::Null)
    }
    fn serialize_some<T: Serialize + ?Sized>(self, value: &T) -> Result<Val, Error> {
        value.serialize(self)
    }
    fn serialize_unit(self) -> Result<Val, Error> {
        Ok(Val::Null)
    }
    fn serialize_unit_struct(self, _: &'static str) -> Result<Val, Error> {
        Ok(Val::Null)
    }
    fn serialize_unit_variant(
        self,
        _: &'static str,
        _: u32,
        variant: &'static str,
    ) -> Result<Val, Error> {
        Ok(name(variant))
    }
    fn serialize_newtype_struct<T: Serialize + ?Sized>(
        self,
        _: &'static str,
        value: &T,
    ) -> Result<Val, Error> {
        value.serialize(self)
    }
    fn serialize_newtype_variant<T: Serialize + ?Sized>(
        self,
        _: &'static str,
        _: u32,
        _: &'static str,
        _: &T,
    ) -> Result<Val, Error> {
        unused()
    }
    fn serialize_seq(self, len: Option<usize>) -> Result<Items, Error> {
        Ok(Items(Vec::with_capacity(len.unwrap_or(0))))
    }
    fn serialize_tuple(self, _: usize) -> Result<Never, Error> {
        unused()
    }
    fn serialize_tuple_struct(self, _: &'static str, _: usize) -> Result<Never, Error> {
        unused()
    }
    fn serialize_tuple_variant(
        self,
        _: &'static str,
        _: u32,
        _: &'static str,
        _: usize,
    ) -> Result<Never, Error> {
        unused()
    }
    fn serialize_map(self, _: Option<usize>) -> Result<Fields, Error> {
        Ok(Fields::default())
    }
    fn serialize_struct(self, _: &'static str, _: usize) -> Result<Fields, Error> {
        Ok(Fields::default())
    }
    fn serialize_struct_variant(
        self,
        _: &'static str,
        _: u32,
        _: &'static str,
        _: usize,
    ) -> Result<Never, Error> {
        unused()
    }
}

/// A name in the code, which isn't copied.
pub(crate) fn name(name: &'static str) -> Val {
    Val::utf8_str(Bytes::from_static(name.as_bytes()))
}

struct Items(Vec<Val>);

impl SerializeSeq for Items {
    type Ok = Val;
    type Error = Error;

    fn serialize_element<T: Serialize + ?Sized>(&mut self, item: &T) -> Result<(), Error> {
        self.0.push(item.serialize(ToValue)?);
        Ok(())
    }
    fn end(self) -> Result<Val, Error> {
        Ok(self.0.into_iter().collect())
    }
}

#[derive(Default)]
struct Fields {
    map: Map,
    key: Option<Val>,
}

impl SerializeMap for Fields {
    type Ok = Val;
    type Error = Error;

    fn serialize_key<T: Serialize + ?Sized>(&mut self, key: &T) -> Result<(), Error> {
        self.key = Some(key.serialize(ToValue)?);
        Ok(())
    }
    fn serialize_value<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), Error> {
        let key = self.key.take().unwrap_or_default();
        self.map.insert(key, value.serialize(ToValue)?);
        Ok(())
    }
    fn end(self) -> Result<Val, Error> {
        Ok(Val::obj(self.map))
    }
}

impl SerializeStruct for Fields {
    type Ok = Val;
    type Error = Error;

    fn serialize_field<T: Serialize + ?Sized>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<(), Error> {
        self.map.insert(name(key), value.serialize(ToValue)?);
        Ok(())
    }
    fn end(self) -> Result<Val, Error> {
        Ok(Val::obj(self.map))
    }
}

/// A value as JSON text of at most `size` bytes, or why that isn't possible. What only jq has is
/// made JSON: bytes a text, a key that isn't a text one, and null what isn't a number or is more
/// than a float can be, which not all JSON parsers take.
pub(crate) fn json(value: &Val, size: usize) -> Result<String, String> {
    let mut out = Limited {
        text: Vec::new(),
        size,
    };
    match write(value, &mut out, 0) {
        // Only whole characters are written
        Ok(()) => String::from_utf8(out.text).map_err(|error| error.to_string()),
        Err(TooMuch::Levels) => Err(format!("an output has more than {DEPTH} levels")),
        Err(TooMuch::Bytes) => Err(format!("an output has more than {size} bytes")),
    }
}

enum TooMuch {
    Levels,
    Bytes,
}

impl<E: Into<std::io::Error>> From<E> for TooMuch {
    fn from(_: E) -> Self {
        Self::Bytes
    }
}

fn write(value: &Val, out: &mut Limited, depth: usize) -> Result<(), TooMuch> {
    if depth > DEPTH {
        return Err(TooMuch::Levels);
    }
    match value {
        Val::Null => out.write_all(b"null")?,
        Val::Bool(value) => write!(out, "{value}")?,
        Val::Num(Num::Int(number)) => write!(out, "{number}")?,
        Val::Num(Num::Float(number)) => serde_json::to_writer(out, number)?,
        // One in the filter as it is written there
        Val::Num(number @ (Num::Dec(_) | Num::BigInt(_))) => {
            let text = number.to_string();
            let float = text.parse().unwrap_or(f64::INFINITY);
            match serde_json::from_str::<&RawValue>(&text) {
                Ok(_) if float.is_finite() => out.write_all(text.as_bytes())?,
                _ => serde_json::to_writer(out, &float)?,
            }
        }
        Val::TStr(text) | Val::BStr(text) => {
            serde_json::to_writer(out, &String::from_utf8_lossy(text))?;
        }
        Val::Arr(items) => {
            out.write_all(b"[")?;
            for (at, item) in items.iter().enumerate() {
                if at > 0 {
                    out.write_all(b",")?;
                }
                write(item, out, depth + 1)?;
            }
            out.write_all(b"]")?;
        }
        Val::Obj(fields) => {
            out.write_all(b"{")?;
            for (at, (key, item)) in fields.iter().enumerate() {
                if at > 0 {
                    out.write_all(b",")?;
                }
                if matches!(key, Val::TStr(_) | Val::BStr(_)) {
                    write(key, out, depth + 1)?;
                } else {
                    let mut text = Limited {
                        text: Vec::new(),
                        size: out.size,
                    };
                    write(key, &mut text, depth + 1)?;
                    serde_json::to_writer(&mut *out, &String::from_utf8_lossy(&text.text))?;
                }
                out.write_all(b":")?;
                write(item, out, depth + 1)?;
            }
            out.write_all(b"}")?;
        }
    }
    Ok(())
}

struct Limited {
    text: Vec<u8>,
    size: usize,
}

impl Write for Limited {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        if self.text.len() + data.len() > self.size {
            return Err(std::io::ErrorKind::FileTooLarge.into());
        }
        self.text.extend_from_slice(data);
        Ok(data.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
