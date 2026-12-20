//! Bound the tree as it is built, including editor fields we won't consume.
//! Deserializing straight into Value would also discard duplicate object keys.

use std::fmt;

use serde::de::{Deserialize, DeserializeSeed, Deserializer, Error, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Value};
use serde_path_to_error::Segment;

use crate::ImportError;

pub(crate) fn parse(bytes: &[u8]) -> Result<Value, ImportError> {
    if bytes.len() > 16 * 1024 * 1024 {
        return Err(ImportError::invalid("", "project exceeds 16 MiB"));
    }
    let mut decoder = serde_json::Deserializer::from_slice(bytes);
    let mut budget = Budget {
        remaining: 250_000,
        reason: "malformed JSON",
    };
    let value = Node {
        budget: &mut budget,
        depth: 0,
    }
    .deserialize(&mut decoder)
    .and_then(|value| decoder.end().map(|()| value))
    .map_err(|error| ImportError::Json {
        line: error.line(),
        column: error.column(),
        reason: budget.reason,
    })?;
    Ok(value)
}

struct Budget {
    remaining: usize,
    reason: &'static str,
}

struct Node<'a> {
    budget: &'a mut Budget,
    depth: u8,
}

impl Node<'_> {
    fn child(&mut self) -> Node<'_> {
        Node {
            budget: self.budget,
            depth: self.depth + 1,
        }
    }

    fn fail<E: Error>(&mut self, reason: &'static str) -> E {
        self.budget.reason = reason;
        E::custom(reason)
    }
}

impl<'de> DeserializeSeed<'de> for Node<'_> {
    type Value = Value;

    fn deserialize<D: Deserializer<'de>>(mut self, decoder: D) -> Result<Value, D::Error> {
        if self.depth > 96 {
            return Err(self.fail("JSON nesting exceeds 96 levels"));
        }
        if self.budget.remaining == 0 {
            return Err(self.fail("project exceeds 250,000 JSON values"));
        }
        self.budget.remaining -= 1;
        decoder.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for Node<'_> {
    type Value = Value;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON value")
    }

    fn visit_map<A: MapAccess<'de>>(mut self, mut input: A) -> Result<Value, A::Error> {
        let mut object = Map::new();
        while let Some(key) = input.next_key::<String>()? {
            if object.contains_key(&key) {
                return Err(self.fail("duplicate JSON field"));
            }
            object.insert(key, input.next_value_seed(self.child())?);
        }
        Ok(Value::Object(object))
    }

    fn visit_seq<A: SeqAccess<'de>>(mut self, mut input: A) -> Result<Value, A::Error> {
        let mut array = Vec::new();
        while let Some(value) = input.next_element_seed(self.child())? {
            array.push(value);
        }
        Ok(Value::Array(array))
    }

    fn visit_str<E>(self, value: &str) -> Result<Value, E> {
        Ok(value.into())
    }

    fn visit_bool<E>(self, value: bool) -> Result<Value, E> {
        Ok(value.into())
    }

    fn visit_i64<E>(self, value: i64) -> Result<Value, E> {
        Ok(value.into())
    }

    fn visit_u64<E>(self, value: u64) -> Result<Value, E> {
        Ok(value.into())
    }

    fn visit_f64<E>(self, value: f64) -> Result<Value, E> {
        Ok(value.into())
    }

    fn visit_unit<E>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }
}

pub(crate) fn pointer_token(key: &str) -> String {
    key.replace('~', "~0").replace('/', "~1")
}

pub(crate) fn read<'de, T: Deserialize<'de>>(
    value: &'de Value,
    path: &str,
) -> Result<T, ImportError> {
    serde_path_to_error::deserialize(value).map_err(|error| {
        let mut location = path.to_owned();
        for segment in error.path() {
            let token = match segment {
                Segment::Seq { index } => index.to_string(),
                Segment::Map { key } | Segment::Enum { variant: key } => pointer_token(key),
                Segment::Unknown => break,
            };
            location.push('/');
            location.push_str(&token);
        }
        ImportError::invalid(location, "missing or malformed Blockbench field")
    })
}

pub(crate) fn array<'a>(
    object: &'a Value,
    field: &str,
    path: &str,
) -> Result<&'a [Value], ImportError> {
    match object.get(field) {
        Some(Value::Array(values)) => Ok(values),
        None => Ok(&[]),
        _ => Err(ImportError::invalid(
            format!("{path}/{field}"),
            "expected an array",
        )),
    }
}
