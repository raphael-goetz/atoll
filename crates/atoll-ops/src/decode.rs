//! Decode operation input and explain a rejection in terms of the published
//! schema. Submitted values and unrecognized keys are caller data: a message
//! names a key only if it is a published property or a near miss of one.

use atoll_types::{ApiError, ErrorCode};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use serde_path_to_error::{Path, Segment};

/// Longest list of field names or values repeated in one message.
const LISTED: usize = 16;

pub(crate) fn decode<T: DeserializeOwned>(schema: &Value, input: &Value) -> Result<T, ApiError> {
    // Serde accepts positional arrays for structs, even when the advertised
    // schema is an object. Enforce the wire shape before deserializing.
    if schema["type"] == "object" && !input.is_object() {
        return Err(invalid(
            String::new(),
            "Send the operation input as a JSON object",
        ));
    }
    serde_path_to_error::deserialize(input)
        .map_err(|error| explain(schema, error.path(), &error.inner().to_string()))
}

fn invalid(path: String, message: impl Into<String>) -> ApiError {
    let mut error = ApiError::new(ErrorCode::InvalidInput, message);
    let path = if path.is_empty() { ".".into() } else { path };
    error.details = json!({ "path": path });
    error
}

fn explain(root: &Value, path: &Path, message: &str) -> ApiError {
    let (at, schemas, rest) = locate(root, path);
    let place = if at.is_empty() {
        "the input".to_owned()
    } else {
        format!("`{at}`")
    };
    // Unless the walk arrived, `schemas` describe a value further out, and
    // only a general text is true.
    if rest == 0
        && let Some(name) = quoted(message, "missing field `")
        && fields(&schemas).contains(&name)
    {
        let path = join(&at, name);
        let error = invalid(path.clone(), format!("Missing required field `{path}`"));
        return match form(root, &schemas, name) {
            Some(form) => error.with_guidance(format!("Send {place} in this form: {form}")),
            None => error,
        };
    }
    // The path of an unknown field ends with that field, one step further.
    if rest <= 1
        && let Some(name) = quoted(message, "unknown field `")
        && schemas.iter().any(|schema| {
            schema["properties"].is_object() || schema["additionalProperties"] == false
        })
    {
        let valid = fields(&schemas);
        let mut error = match nearest(name, &valid) {
            Some(near) => {
                let path = join(&at, name);
                let mut error = invalid(
                    path.clone(),
                    format!("Unknown field `{path}`. Did you mean `{near}`?"),
                );
                error.details["suggestion"] = json!(near);
                error
            }
            None if valid.is_empty() => {
                invalid(at, format!("Unknown field in {place}, which takes none"))
            }
            None => invalid(
                at,
                format!("Unknown field in {place}. Valid fields: {}", list(&valid)),
            ),
        };
        error.details["expected"] = json!(valid);
        return error;
    }
    if message.starts_with("unknown variant `")
        && let Some((_, expected)) = message.rsplit_once(", expected ")
    {
        // Everything after the last separator is the type's own vocabulary.
        let valid: Vec<_> = expected.split('`').skip(1).step_by(2).collect();
        if !valid.is_empty() {
            let mut error = invalid(at, format!("Use one of these in {place}: {}", list(&valid)));
            error.details["expected"] = json!(valid);
            return error;
        }
    }
    if rest == 0 && message.starts_with("invalid type: ") {
        let types = types(&schemas);
        if !types.is_empty() {
            return invalid(
                at,
                format!("Wrong type in {place}. Expected {}", types.join(" or ")),
            );
        }
    }
    let message = if at.is_empty() {
        "Check input against the operation schema".to_owned()
    } else {
        format!("Invalid value in {place}. Check it against the operation schema")
    };
    invalid(at, message)
}

/// The required fields of the object that lacks `name`, each with its type in
/// place of a value. None if the variants that require `name` differ, because
/// the schemas alone do not tell which one the caller meant.
fn form(root: &Value, schemas: &[&Value], name: &str) -> Option<Value> {
    let mut forms = schemas.iter().filter_map(|schema| {
        let required = schema["required"].as_array()?;
        let properties = schema["properties"].as_object()?;
        let fields = required.iter().filter_map(Value::as_str);
        let form = fields.filter_map(|field| {
            let types = types(&expand(root, [properties.get(field)?]));
            let kind = if types.is_empty() {
                "value".to_owned()
            } else {
                types.join(" or ")
            };
            Some((field.to_owned(), json!(format!("<{kind}>"))))
        });
        let named = required.iter().any(|field| field == name);
        named.then(|| form.collect::<Value>())
    });
    let first = forms.next()?;
    forms.all(|form| form == first).then_some(first)
}

fn list(names: &[&str]) -> String {
    let mut text = names[..names.len().min(LISTED)].join(", ");
    if names.len() > LISTED {
        text.push_str(", …");
    }
    text
}

fn join(at: &str, name: &str) -> String {
    if at.is_empty() {
        name.to_owned()
    } else {
        format!("{at}.{name}")
    }
}

fn quoted<'a>(message: &'a str, prefix: &str) -> Option<&'a str> {
    message.strip_prefix(prefix)?.split('`').next()
}

/// Follow a path as far as the schema publishes it. Returns the published
/// part, every schema that may describe the value there and the number of
/// steps that are left. A free-form map key is caller data and appears as
/// `<key>`.
fn locate<'a>(root: &'a Value, path: &Path) -> (String, Vec<&'a Value>, usize) {
    let mut at = String::new();
    let mut here = expand(root, [root]);
    let steps = path.iter().len();
    for (done, segment) in path.iter().enumerate() {
        let (next, label) = match segment {
            Segment::Map { key } | Segment::Enum { variant: key } => (
                here.iter()
                    .filter_map(|schema| schema["properties"].get(key))
                    .collect::<Vec<_>>(),
                join(&at, key),
            ),
            Segment::Seq { index } => (
                here.iter()
                    .filter_map(|schema| {
                        schema["prefixItems"]
                            .get(*index)
                            .or_else(|| schema.get("items"))
                    })
                    .collect(),
                format!("{at}[{index}]"),
            ),
            Segment::Unknown => return (at, here, steps - done),
        };
        let (next, label) = match segment {
            Segment::Map { .. } if next.is_empty() => (
                here.iter()
                    .filter_map(|schema| schema.get("additionalProperties"))
                    .filter(|values| values.is_object())
                    .collect(),
                join(&at, "<key>"),
            ),
            _ => (next, label),
        };
        if next.is_empty() {
            return (at, here, steps - done);
        }
        at = label;
        here = expand(root, next);
    }
    (at, here, 0)
}

/// Resolve references, and list the alternatives of nullable and union types.
fn expand<'a>(root: &'a Value, schemas: impl IntoIterator<Item = &'a Value>) -> Vec<&'a Value> {
    let mut open: Vec<_> = schemas.into_iter().collect();
    let mut found: Vec<&Value> = Vec::new();
    while let Some(schema) = open.pop() {
        if found.iter().any(|known| std::ptr::eq(*known, schema)) {
            continue;
        }
        found.push(schema);
        if let Some(target) = schema["$ref"]
            .as_str()
            .and_then(|reference| root.pointer(reference.strip_prefix('#')?))
        {
            open.push(target);
        }
        for key in ["anyOf", "oneOf", "allOf"] {
            open.extend(schema[key].as_array().into_iter().flatten());
        }
    }
    found
}

fn fields<'a>(schemas: &[&'a Value]) -> Vec<&'a str> {
    let mut names: Vec<_> = schemas
        .iter()
        .filter_map(|schema| schema["properties"].as_object())
        .flat_map(|properties| properties.keys().map(String::as_str))
        .collect();
    names.sort_unstable();
    names.dedup();
    names
}

fn types<'a>(schemas: &[&'a Value]) -> Vec<&'a str> {
    let mut names: Vec<_> = schemas
        .iter()
        .flat_map(|schema| match &schema["type"] {
            Value::Array(types) => types.iter().filter_map(Value::as_str).collect(),
            other => other.as_str().into_iter().collect::<Vec<_>>(),
        })
        .collect();
    names.sort_unstable();
    names.dedup();
    names
}

/// The published name a caller most likely meant: a typo of at most two
/// edits, or a leading or trailing part such as `network` for `network_id`.
fn nearest<'a>(given: &str, valid: &[&'a str]) -> Option<&'a str> {
    if given.len() > 64 {
        return None;
    }
    let part = |name: &str| {
        given.len() >= 2
            && (name
                .strip_prefix(given)
                .is_some_and(|rest| rest.starts_with('_'))
                || name
                    .strip_suffix(given)
                    .is_some_and(|rest| rest.ends_with('_')))
    };
    valid
        .iter()
        .filter_map(|name| {
            let edits = edits(given, name);
            let close = edits <= 2 && edits * 3 <= name.len();
            let part = part(name);
            // A whole part is no typo: `node` means `node_id`, not `mode`.
            (close || part).then_some((!part, edits, *name))
        })
        .min()
        .map(|(_, _, name)| name)
}

/// Insertions, deletions, replacements and swaps of neighbours between two
/// names. A swap counts once, because it is one slip: `prots` for `ports`.
fn edits(a: &str, b: &str) -> usize {
    let (a, b): (Vec<_>, Vec<_>) = (a.chars().collect(), b.chars().collect());
    let mut before = Vec::new();
    let mut above: Vec<_> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut row = vec![i];
        for j in 1..=b.len() {
            let change = above[j - 1] + usize::from(a[i - 1] != b[j - 1]);
            let mut least = change.min(above[j] + 1).min(row[j - 1] + 1);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                least = least.min(before[j - 2] + 1);
            }
            row.push(least);
        }
        before = std::mem::replace(&mut above, row);
    }
    above[b.len()]
}

#[cfg(test)]
mod tests {
    use schemars::JsonSchema;
    use serde::Deserialize;

    use super::*;

    #[derive(Debug, Deserialize, JsonSchema)]
    #[serde(deny_unknown_fields)]
    #[allow(dead_code)]
    struct Ports {
        first: u16,
        last: u16,
    }

    #[derive(Debug, Deserialize, JsonSchema)]
    #[serde(rename_all = "snake_case")]
    enum Mode {
        Ask,
        Plan,
    }

    #[derive(Debug, Deserialize, JsonSchema)]
    #[serde(deny_unknown_fields)]
    #[allow(dead_code)]
    struct Node {
        node_id: String,
        ports: Option<Vec<Ports>>,
        mode: Option<Mode>,
        labels: Option<std::collections::BTreeMap<String, u32>>,
    }

    fn reject(input: Value) -> ApiError {
        let schema = schemars::schema_for!(Node).into();
        decode::<Node>(&schema, &input).unwrap_err()
    }

    #[test]
    fn edits_count_a_swap_once() {
        for (a, b, count) in [
            ("ports", "ports", 0),
            ("prots", "ports", 1),
            ("port", "ports", 1),
            ("node", "mode", 1),
            ("", "abc", 3),
            ("start", "last", 3),
        ] {
            assert_eq!(edits(a, b), count, "{a} {b}");
            assert_eq!(edits(b, a), count, "{b} {a}");
        }
    }

    #[test]
    fn rejections_name_the_field_and_the_nearest_valid_name() {
        for (input, path, text) in [
            (json!({}), "node_id", "Missing required field `node_id`"),
            (
                json!({"node_id":"a","ports":[{"first":1}]}),
                "ports[0].last",
                "Missing required field `ports[0].last`",
            ),
            (
                json!({"node":"a"}),
                "node",
                "Unknown field `node`. Did you mean `node_id`?",
            ),
            (
                json!({"node_id":"a","prots":[]}),
                "prots",
                "Unknown field `prots`. Did you mean `ports`?",
            ),
            (
                json!({"node_id":"a","ports":[{"start":1,"end":2}]}),
                "ports[0]",
                "Unknown field in `ports[0]`. Valid fields: first, last",
            ),
            (
                json!({"node_id":"a","mode":"secret, expected `x`"}),
                "mode",
                "Use one of these in `mode`: ask, plan",
            ),
            (
                json!({"node_id":7}),
                "node_id",
                "Wrong type in `node_id`. Expected string",
            ),
            (json!([]), ".", "Send the operation input as a JSON object"),
        ] {
            let error = reject(input.clone());
            assert_eq!(error.details["path"], path, "{input}: {error}");
            assert_eq!(error.message, text, "{input}");
        }
    }

    #[test]
    fn a_missing_field_shows_the_form_of_a_valid_input() {
        for (input, form) in [
            (
                json!({}),
                r#"Send the input in this form: {"node_id":"<string>"}"#,
            ),
            (
                json!({"node_id":"a","ports":[{"first":1}]}),
                r#"Send `ports[0]` in this form: {"first":"<integer>","last":"<integer>"}"#,
            ),
        ] {
            assert_eq!(reject(input).guidance(), Some(form));
        }
    }

    #[derive(Debug, Deserialize, JsonSchema)]
    #[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
    #[allow(dead_code)]
    enum Review {
        Start { dimension: String, text: String },
        Reply { thread: u32, text: String },
        Resolve { thread: u32 },
        Reopen { thread: u32 },
    }

    #[derive(Debug, Deserialize, JsonSchema)]
    #[allow(dead_code)]
    struct Comment {
        change: Review,
    }

    #[test]
    fn a_missing_field_never_shows_the_form_of_another_variant() {
        let schema = schemars::schema_for!(Comment).into();
        let reject =
            |change: Value| decode::<Comment>(&schema, &json!({ "change": change })).unwrap_err();
        // As in map.comment: two variants need a text, and their forms differ.
        for change in [
            json!({"action":"start","dimension":"overworld"}),
            json!({"action":"reply","thread":1}),
        ] {
            let error = reject(change);
            assert_eq!(error.message, "Missing required field `change.text`");
            assert_eq!(error.guidance(), None);
        }
        // Only one variant has a dimension.
        let error = reject(json!({"action":"start","text":"a"}));
        assert_eq!(
            error.guidance(),
            Some(
                r#"Send `change` in this form: {"action":"<string>","dimension":"<string>","text":"<string>"}"#
            )
        );
    }

    #[test]
    fn submitted_values_and_foreign_keys_stay_out_of_the_error() {
        for input in [
            json!({"node_id":{"marker":1}}),
            json!({"node_id":"a","marker":true}),
            json!({"node_id":"a","mode":"marker"}),
            json!({"node_id":"a","labels":{"marker":"marker"}}),
            json!({"node_id":"a","ports":[{"first":"marker","last":1}]}),
        ] {
            let error = reject(input.clone());
            assert!(!json!(error).to_string().contains("marker"), "{error:?}");
        }
    }

    #[derive(Debug, Deserialize, JsonSchema)]
    #[serde(deny_unknown_fields)]
    #[allow(dead_code)]
    struct World {
        // As in sanction.issue and map.metadata.update.
        translations: std::collections::BTreeMap<String, String>,
        dimensions: std::collections::BTreeMap<String, Ports>,
    }

    #[test]
    fn an_error_inside_a_map_describes_the_entry_and_not_the_map() {
        let schema = schemars::schema_for!(World).into();
        let reject = |input: Value| decode::<World>(&schema, &input).unwrap_err();
        for (input, path, text) in [
            (
                json!({"translations":{"marker":7},"dimensions":{}}),
                "translations.<key>",
                "Wrong type in `translations.<key>`. Expected string",
            ),
            (
                json!({"translations":{},"dimensions":{"marker":{"first":1,"last":2,"other":3}}}),
                "dimensions.<key>",
                "Unknown field in `dimensions.<key>`. Valid fields: first, last",
            ),
            (
                json!({"translations":{},"dimensions":{"marker":{"first":1}}}),
                "dimensions.<key>.last",
                "Missing required field `dimensions.<key>.last`",
            ),
            (
                json!({"translations":[],"dimensions":{}}),
                "translations",
                "Wrong type in `translations`. Expected object",
            ),
        ] {
            let error = reject(input);
            assert_eq!(error.message, text);
            assert_eq!(error.details["path"], path);
            assert!(!json!(error).to_string().contains("marker"));
        }
    }

    #[test]
    fn an_unpublished_path_gets_the_general_text() {
        // The schema says nothing about the entries of the map.
        let schema = json!({"type":"object","properties":{
            "dimensions":{"type":"object"}, "translations":{"type":"object"}
        }});
        for input in [
            json!({"translations":{"marker":7},"dimensions":{}}),
            json!({"translations":{},"dimensions":{"marker":{"first":1,"last":2,"other":3}}}),
        ] {
            let error = decode::<World>(&schema, &input).unwrap_err();
            assert!(error.message.starts_with("Invalid value in `"), "{error}");
            assert!(!json!(error).to_string().contains("marker"));
        }
    }
}
