//! Decode once, rejecting duplicate fields before a JSON map can overwrite them.
use ritsukage_locale::tr;
use serde::de::{DeserializeSeed, Deserializer, Error, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Value};
use std::{fmt, io};

pub(super) fn parse(bytes: &[u8]) -> io::Result<(Value, usize)> {
    let text = std::str::from_utf8(bytes).map_err(|_| super::invalid())?;
    let mut decoder = serde_json::Deserializer::from_str(text);
    let mut remaining = 100_000;
    let value = Node {
        remaining: &mut remaining,
        depth: 0,
    }
    .deserialize(&mut decoder)
    .and_then(|value| decoder.end().map(|_| value))
    .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, tr!(input_channel_invalid_json)))?;
    // Match the original hub's UTF-16 byte accounting for channel statistics.
    Ok((value, text.encode_utf16().count() * 2))
}

struct Node<'a> {
    remaining: &'a mut usize,
    depth: u8,
}
impl<'de> DeserializeSeed<'de> for Node<'_> {
    type Value = Value;
    fn deserialize<D: Deserializer<'de>>(self, decoder: D) -> Result<Value, D::Error> {
        if *self.remaining == 0 {
            return Err(D::Error::custom("size"));
        }
        *self.remaining -= 1;
        decoder.deserialize_any(self)
    }
}
impl<'de> Visitor<'de> for Node<'_> {
    type Value = Value;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("JSON")
    }
    fn visit_bool<E>(self, v: bool) -> Result<Value, E> {
        Ok(v.into())
    }
    fn visit_i64<E>(self, v: i64) -> Result<Value, E> {
        Ok(v.into())
    }
    fn visit_u64<E>(self, v: u64) -> Result<Value, E> {
        Ok(v.into())
    }
    fn visit_f64<E: Error>(self, v: f64) -> Result<Value, E> {
        serde_json::Number::from_f64(v)
            .map(Value::Number)
            .ok_or_else(|| E::custom("number"))
    }
    fn visit_str<E>(self, v: &str) -> Result<Value, E> {
        Ok(v.into())
    }
    fn visit_unit<E>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut items: A) -> Result<Value, A::Error> {
        if self.depth >= 64 {
            return Err(A::Error::custom("depth"));
        }
        let mut result = Vec::new();
        while let Some(item) = items.next_element_seed(Node {
            remaining: &mut *self.remaining,
            depth: self.depth + 1,
        })? {
            result.push(item);
        }
        Ok(Value::Array(result))
    }
    fn visit_map<A: MapAccess<'de>>(self, mut fields: A) -> Result<Value, A::Error> {
        if self.depth >= 64 {
            return Err(A::Error::custom("depth"));
        }
        let mut result = Map::new();
        while let Some(key) = fields.next_key::<String>()? {
            if result.contains_key(&key) {
                return Err(A::Error::custom("duplicate"));
            }
            let value = fields.next_value_seed(Node {
                remaining: &mut *self.remaining,
                depth: self.depth + 1,
            })?;
            result.insert(key, value);
        }
        Ok(Value::Object(result))
    }
}
