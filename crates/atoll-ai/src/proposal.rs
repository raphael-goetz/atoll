//! Typed proposals parsed from untrusted model answers.
//!
//! A model answer is data. It can never name a scope, a budget, a reviewer
//! or a mode. Parsing only extracts one JSON object and checks its outer
//! shape and bounds. The caller validates the payload against the content
//! schema of the requested kind before anything is planned.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// Largest serialized payload accepted from a model.
pub const MAX_PAYLOAD_BYTES: usize = 64 * 1024;
const MAX_NOTES: usize = 16;
const MAX_NOTE_BYTES: usize = 512;
const MAX_PATH_BYTES: usize = 256;
const MAX_REASON_BYTES: usize = 1024;

/// Content families Tern can draft.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DraftKind {
    /// A custom item.
    Item,
    /// A custom mob.
    Mob,
    /// An inventory menu.
    Menu,
}

impl DraftKind {
    /// Lowercase label used in prompts and the UI.
    pub fn label(self) -> &'static str {
        match self {
            Self::Item => "item",
            Self::Mob => "mob",
            Self::Menu => "menu",
        }
    }
}

/// Why a model answer was not accepted. Shown to the user and sent back to
/// the model as repair feedback.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Rejection {
    /// JSON Pointer of the offending field, `""` for the whole answer.
    pub path: String,
    /// What is wrong, in one sentence.
    pub reason: String,
}

impl Rejection {
    /// Build a rejection. Both texts may quote the model's answer, for example
    /// an unknown field name, so each is cut to a length a person can read.
    pub fn new(path: impl Into<String>, reason: impl Into<String>) -> Self {
        Self {
            path: clip(path.into(), MAX_PATH_BYTES),
            reason: clip(reason.into(), MAX_REASON_BYTES),
        }
    }
}

fn clip(mut text: String, limit: usize) -> String {
    if text.len() > limit {
        text.truncate(text.floor_char_boundary(limit));
        text.push('…');
    }
    text
}

impl std::fmt::Display for Rejection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.path.is_empty() {
            f.write_str(&self.reason)
        } else {
            write!(f, "{}: {}", self.path, self.reason)
        }
    }
}

/// An editable content draft proposed by the model.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DraftProposal {
    /// Requested family.
    pub kind: DraftKind,
    /// Namespaced content key, such as `demo:ember_blade`.
    pub key: String,
    /// Draft title shown to reviewers.
    pub name: String,
    /// Definition validated against the family's content schema.
    pub payload: Value,
    /// Choices the model made where the brief was silent.
    #[serde(default)]
    pub assumptions: Vec<String>,
    /// Points the brief left open, for the author to resolve.
    #[serde(default)]
    pub questions: Vec<String>,
}

/// A registry call proposed by the model in Operate mode.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OperationProposal {
    /// Dotted operation name.
    pub operation: String,
    /// Operation input.
    #[serde(default = "empty")]
    pub input: Value,
    /// One-line explanation for the reviewer.
    #[serde(default)]
    pub summary: String,
}

fn empty() -> Value {
    Value::Object(Map::new())
}

/// Extract the single JSON object in an answer, tolerating a Markdown code
/// fence around it.
pub fn object(answer: &str) -> Result<Map<String, Value>, Rejection> {
    let trimmed = answer.trim();
    let body = trimmed
        .strip_prefix("```json")
        .or_else(|| trimmed.strip_prefix("```"))
        .and_then(|rest| rest.strip_suffix("```"))
        .unwrap_or(trimmed)
        .trim();
    match serde_json::from_str(body) {
        Ok(Value::Object(map)) => Ok(map),
        _ => Err(Rejection::new("", "Answer with exactly one JSON object")),
    }
}

fn notes(map: &Map<String, Value>, field: &str) -> Result<Vec<String>, Rejection> {
    let Some(value) = map.get(field) else {
        return Ok(Vec::new());
    };
    let path = format!("/{field}");
    let list = value
        .as_array()
        .ok_or_else(|| Rejection::new(&path, "Use a list of strings"))?;
    if list.len() > MAX_NOTES {
        return Err(Rejection::new(&path, "List at most 16 entries"));
    }
    list.iter()
        .enumerate()
        .map(|(i, note)| match note.as_str() {
            Some(text) if !text.trim().is_empty() && text.len() <= MAX_NOTE_BYTES => {
                Ok(text.trim().to_owned())
            }
            _ => Err(Rejection::new(
                format!("{path}/{i}"),
                "Use a nonempty string of at most 512 bytes",
            )),
        })
        .collect()
}

/// Is this a namespaced lowercase key such as `demo:ember_blade`?
pub fn valid_key(key: &str) -> bool {
    let Some((namespace, path)) = key.split_once(':') else {
        return false;
    };
    let ok = |part: &str, extra: &[u8]| {
        !part.is_empty()
            && part.bytes().all(|b| {
                b.is_ascii_lowercase()
                    || b.is_ascii_digit()
                    || b"_-.".contains(&b)
                    || extra.contains(&b)
            })
    };
    key.len() <= 128 && ok(namespace, b"") && ok(path, b"/")
}

impl DraftProposal {
    /// Parse the outer shape of a draft answer for the requested kind.
    pub fn parse(kind: DraftKind, answer: &str) -> Result<Self, Rejection> {
        let mut map = object(answer)?;
        for field in map.keys() {
            if !matches!(
                field.as_str(),
                "kind" | "key" | "name" | "payload" | "assumptions" | "questions"
            ) {
                return Err(Rejection::new(
                    "",
                    "Use only kind, key, name, payload, assumptions and questions",
                ));
            }
        }
        if let Some(stated) = map.get("kind")
            && stated.as_str() != Some(kind.label())
        {
            return Err(Rejection::new(
                "/kind",
                format!("Draft a {} as requested", kind.label()),
            ));
        }
        let key = match map.get("key").and_then(Value::as_str) {
            Some(key) if valid_key(key) => key.to_owned(),
            _ => {
                return Err(Rejection::new(
                    "/key",
                    "Use a lowercase namespaced key such as demo:ember_blade",
                ));
            }
        };
        let name = match map.get("name").and_then(Value::as_str).map(str::trim) {
            Some(name) if !name.is_empty() && name.len() <= 128 => name.to_owned(),
            _ => return Err(Rejection::new("/name", "Use a title of 1-128 bytes")),
        };
        let payload = match map.remove("payload") {
            Some(Value::Object(payload)) => Value::Object(payload),
            _ => return Err(Rejection::new("/payload", "Use a JSON object")),
        };
        if payload.to_string().len() > MAX_PAYLOAD_BYTES {
            return Err(Rejection::new("/payload", "Keep the payload under 64 KiB"));
        }
        Ok(Self {
            kind,
            key,
            name,
            payload,
            assumptions: notes(&map, "assumptions")?,
            questions: notes(&map, "questions")?,
        })
    }
}

impl OperationProposal {
    /// Parse an Operate answer.
    pub fn parse(answer: &str) -> Result<Self, Rejection> {
        let map = object(answer)?;
        let proposal: Self = serde_json::from_value(Value::Object(map))
            .map_err(|_| Rejection::new("", "Use only operation, input and summary"))?;
        if !proposal.input.is_object() {
            return Err(Rejection::new("/input", "Use a JSON object"));
        }
        if proposal.summary.len() > MAX_NOTE_BYTES {
            return Err(Rejection::new(
                "/summary",
                "Keep the summary under 512 bytes",
            ));
        }
        Ok(proposal)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rejection_quotes_only_the_start_of_a_long_answer() {
        let rejection = Rejection::new("/ä".repeat(9000), "ä".repeat(9000));
        assert!(rejection.path.len() <= MAX_PATH_BYTES + 3);
        assert!(rejection.reason.len() <= MAX_REASON_BYTES + 3);
        assert!(rejection.path.ends_with('…') && rejection.reason.ends_with('…'));
        let short = Rejection::new("/payload/model", "Leave out model");
        assert_eq!(short.to_string(), "/payload/model: Leave out model");
    }

    #[test]
    fn drafts_are_parsed_from_plain_or_fenced_json() {
        let answer = "```json\n{\"key\":\"demo:blade\",\"name\":\"Blade\",\"payload\":{},\"assumptions\":[\"iron base\"]}\n```";
        let draft = DraftProposal::parse(DraftKind::Item, answer).unwrap();
        assert_eq!(draft.key, "demo:blade");
        assert_eq!(draft.assumptions, ["iron base"]);
    }

    #[test]
    fn invalid_answers_are_rejected_with_a_reason() {
        for (answer, path) in [
            ("not json", ""),
            ("[1]", ""),
            (r#"{"key":"Bad Key","name":"x","payload":{}}"#, "/key"),
            (r#"{"key":"a:b","name":"","payload":{}}"#, "/name"),
            (r#"{"key":"a:b","name":"x","payload":[]}"#, "/payload"),
            (
                r#"{"kind":"mob","key":"a:b","name":"x","payload":{}}"#,
                "/kind",
            ),
            (
                r#"{"key":"a:b","name":"x","payload":{},"questions":[1]}"#,
                "/questions/0",
            ),
            (
                r#"{"key":"a:b","name":"x","payload":{},"scope":"network:all"}"#,
                "",
            ),
        ] {
            let error = DraftProposal::parse(DraftKind::Item, answer).unwrap_err();
            assert_eq!(error.path, path, "{answer}");
            assert!(!error.reason.is_empty());
        }
    }

    #[test]
    fn operation_answers_take_only_known_fields() {
        let ok = OperationProposal::parse(r#"{"operation":"system.info","input":{}}"#).unwrap();
        assert_eq!(ok.operation, "system.info");
        assert!(OperationProposal::parse(r#"{"operation":"x.y","plan_id":"p"}"#).is_err());
        assert!(OperationProposal::parse(r#"{"operation":"x.y","input":3}"#).is_err());
    }
}
