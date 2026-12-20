//! Build a bounded tree in one pass. Counting after parsing would let even
//! a small file containing millions of tiny values allocate a large tree.

use std::fmt;

use serde::de::{DeserializeSeed, Deserializer, Error, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Value};

use super::{Diagnostics, Limits, invalid};

pub(crate) fn parse(bytes: &[u8], limits: &Limits, max_array: usize) -> Result<Value, Diagnostics> {
    if bytes.len() > limits.max_json_bytes {
        return Err(invalid("JSON exceeds the document byte limit"));
    }
    let mut budget = Budget {
        nodes: limits.max_json_nodes,
        max_array,
        failure: "malformed JSON",
    };
    let mut decoder = serde_json::Deserializer::from_slice(bytes);
    let value = Node {
        budget: &mut budget,
        depth: limits.max_json_depth,
    }
    .deserialize(&mut decoder)
    .map_err(|_| invalid(budget.failure))?;
    decoder
        .end()
        .map_err(|_| invalid("trailing data after JSON"))?;
    Ok(value)
}

struct Budget {
    nodes: usize,
    max_array: usize,
    failure: &'static str,
}

impl Budget {
    fn fail<E: Error>(&mut self, reason: &'static str) -> E {
        self.failure = reason;
        E::custom(reason)
    }
}

struct Node<'a> {
    budget: &'a mut Budget,
    depth: usize,
}

impl<'de> DeserializeSeed<'de> for Node<'_> {
    type Value = Value;

    fn deserialize<D: Deserializer<'de>>(self, decoder: D) -> Result<Value, D::Error> {
        if self.budget.nodes == 0 {
            return Err(self.budget.fail("JSON exceeds the value count limit"));
        }
        self.budget.nodes -= 1;
        decoder.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for Node<'_> {
    type Value = Value;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON value")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Value, A::Error> {
        if self.depth == 0 {
            return Err(self.budget.fail("JSON exceeds the nesting limit"));
        }
        let mut object = Map::new();
        while let Some(key) = map.next_key::<String>()? {
            if object.contains_key(&key) {
                return Err(self.budget.fail("duplicate JSON field"));
            }
            let value = map.next_value_seed(Node {
                budget: self.budget,
                depth: self.depth - 1,
            })?;
            object.insert(key, value);
        }
        Ok(Value::Object(object))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Value, A::Error> {
        if self.depth == 0 {
            return Err(self.budget.fail("JSON exceeds the nesting limit"));
        }
        let mut values = Vec::new();
        while let Some(value) = seq.next_element_seed(Node {
            budget: self.budget,
            depth: self.depth - 1,
        })? {
            if values.len() == self.budget.max_array {
                return Err(self.budget.fail("JSON exceeds the array length limit"));
            }
            values.push(value);
        }
        Ok(Value::Array(values))
    }

    fn visit_str<E>(self, value: &str) -> Result<Value, E> {
        Ok(value.into())
    }

    fn visit_u64<E>(self, value: u64) -> Result<Value, E> {
        Ok(value.into())
    }

    fn visit_i64<E>(self, value: i64) -> Result<Value, E> {
        Ok(value.into())
    }

    fn visit_f64<E>(self, value: f64) -> Result<Value, E> {
        Ok(value.into())
    }

    fn visit_bool<E>(self, value: bool) -> Result<Value, E> {
        Ok(value.into())
    }

    fn visit_unit<E>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }
}
