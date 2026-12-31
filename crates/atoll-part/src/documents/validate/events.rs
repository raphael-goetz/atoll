use std::{collections::BTreeSet, ptr, slice};

use serde_json::Value;

use super::super::{Definition, LOCAL_REF_LIMIT};

impl Definition {
    // Every value that can cross the public boundary needs a declared shape.
    // In particular, closing an object does not disable patternProperties,
    // and an array's items schema does not constrain its prefixItems.
    pub(super) fn closed_event(&self) -> bool {
        if !self.references.is_empty() || !self.players.is_empty() {
            return false;
        }
        let mut pending = vec![&self.json_schema];
        let mut seen = BTreeSet::new();
        while let Some(node) = pending.pop() {
            let mut remaining = LOCAL_REF_LIMIT;
            let Some(schema) = self.local(node, &mut remaining) else {
                return false;
            };
            if seen.is_empty() && schema["type"] != "object" {
                return false;
            }
            // The schema is immutable. Visit each shared node once, even
            // when a local reference points back to an ancestor.
            if !seen.insert(ptr::from_ref(schema)) {
                continue;
            }
            let kinds = match schema.get("type") {
                Some(Value::Array(kinds)) => kinds.as_slice(),
                Some(kind) => slice::from_ref(kind),
                None if scalar_choices(schema) => continue,
                None => return false,
            };
            for kind in kinds {
                match kind.as_str() {
                    Some("object") => {
                        let Some(fields) = schema["properties"].as_object() else {
                            return false;
                        };
                        if schema["additionalProperties"] != false
                            || schema.get("patternProperties").is_some()
                        {
                            return false;
                        }
                        pending.extend(fields.values());
                    }
                    Some("array") => {
                        let Some(items) = schema.get("items") else {
                            return false;
                        };
                        if items != false {
                            pending.push(items);
                        }
                        if let Some(prefix) = schema["prefixItems"].as_array() {
                            pending.extend(prefix);
                        }
                    }
                    Some("boolean" | "integer" | "number" | "string" | "null") => {}
                    _ => return false,
                }
            }
        }
        true
    }
}

fn scalar_choices(schema: &Value) -> bool {
    let scalar = |v: &Value| !v.is_array() && !v.is_object();
    schema.get("const").is_some_and(scalar)
        || schema["enum"]
            .as_array()
            .is_some_and(|values| values.iter().all(scalar))
}
