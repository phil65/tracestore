//! JSON text as Python objects.

use std::borrow::Cow;
use std::fmt;

use pyo3::prelude::*;
use pyo3::types::{PyBool, PyDict, PyList, PyString};
use serde::de::{self, DeserializeSeed, Deserializer, MapAccess, SeqAccess, Visitor};

/// The object for a JSON document.
///
/// What sonic-rs refuses (numbers beyond a float's range, more than 128 levels) Python's own
/// parser reads. What that can't read either (thousands of levels) is an empty dict: one
/// call's arguments must not lose the conversation.
pub fn to_python<'py>(py: Python<'py>, text: &str) -> PyResult<Bound<'py, PyAny>> {
    let mut deserializer = sonic_rs::Deserializer::from_str(text);
    if let Ok(object) = Object(py).deserialize(&mut deserializer) {
        return Ok(object);
    }
    let loads = py.import("json")?.getattr("loads")?;
    Ok(loads
        .call1((text,))
        .unwrap_or_else(|_| PyDict::new(py).into_any()))
}

#[derive(Clone, Copy)]
struct Object<'py>(Python<'py>);

/// Python only fails here when it is out of memory.
fn failed<E: de::Error>(error: impl fmt::Display) -> E {
    E::custom(error)
}

impl<'de, 'py> DeserializeSeed<'de> for Object<'py> {
    type Value = Bound<'py, PyAny>;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_any(self)
    }
}

impl<'de, 'py> Visitor<'de> for Object<'py> {
    type Value = Bound<'py, PyAny>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON value")
    }
    fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
        Ok(self.0.None().into_bound(self.0))
    }
    fn visit_bool<E: de::Error>(self, v: bool) -> Result<Self::Value, E> {
        Ok(PyBool::new(self.0, v).to_owned().into_any())
    }
    fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> {
        let Ok(number) = v.into_pyobject(self.0);
        Ok(number.into_any())
    }
    fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
        let Ok(number) = v.into_pyobject(self.0);
        Ok(number.into_any())
    }
    fn visit_f64<E: de::Error>(self, v: f64) -> Result<Self::Value, E> {
        let Ok(number) = v.into_pyobject(self.0);
        Ok(number.into_any())
    }
    fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
        Ok(PyString::new(self.0, v).into_any())
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        let list = PyList::empty(self.0);
        while let Some(item) = seq.next_element_seed(self)? {
            list.append(item).map_err(failed)?;
        }
        Ok(list.into_any())
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let dict = PyDict::new(self.0);
        while let Some(key) = map.next_key::<Cow<'de, str>>()? {
            dict.set_item(key.as_ref(), map.next_value_seed(self)?)
                .map_err(failed)?;
        }
        Ok(dict.into_any())
    }
}
