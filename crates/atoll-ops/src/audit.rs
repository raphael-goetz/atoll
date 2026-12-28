//! Public wire types for permission-checked inspection and export of audit history.

use atoll_types::{Cursor, ErrorCode, Mode, OperationId, Timestamp};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::{PlanId, PrincipalKind, Risk};

/// Placeholder for an argument value withheld from the audit trail.
pub const REDACTED: &str = "[redacted]";
const MAX_ITEMS: usize = 8;
const MAX_DEPTH: usize = 8;
const MAX_BYTES: usize = 2048;

/// Redacted target of the resources in a plan or denied access. The privacy
/// owner uses the same encoding when locating events about a known subject.
pub fn resource_target(resources: &[String]) -> String {
    let mut hash = blake3::Hasher::new();
    for resource in resources {
        hash.update(&(resource.len() as u64).to_le_bytes());
        hash.update(resource.as_bytes());
    }
    hash.finalize().to_hex().to_string()
}

/// Redacted shape of the arguments of one call, recorded by agent surfaces.
/// Published field names, numbers, booleans, closed-vocabulary strings and
/// typed infrastructure references remain. Free text, credentials, personal references
/// and keys of free-form maps are replaced before the record is staged.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AuditRequest {
    /// Trusted management surface that carried the call, such as `mcp`.
    pub surface: String,
    /// Generated tool name used by the caller.
    pub tool: String,
    /// Requested execution phase.
    pub mode: Mode,
    /// Redacted operation arguments. Never contains plan approval tokens.
    pub params: Value,
}

/// Replace every value the schema does not identify as safe to retain.
/// The result is bounded in depth, list length and serialized size.
pub fn redact(schema: &Value, input: &Value) -> Value {
    let value = walk(schema, schema, input, 0);
    match serde_json::to_vec(&value) {
        Ok(bytes) if bytes.len() <= MAX_BYTES => value,
        _ => {
            let fields: Vec<_> = input
                .as_object()
                .map(|obj| {
                    obj.keys()
                        .filter(|key| published(schema, schema, key))
                        .take(32)
                        .cloned()
                        .collect()
                })
                .unwrap_or_default();
            json!({"truncated": true, "fields": fields})
        }
    }
}

// Resolve document-relative references and collect every alternative so a
// field or literal published by any branch of a union is recognized.
fn alternatives<'a>(root: &'a Value, schema: &'a Value, out: &mut Vec<&'a Value>, depth: usize) {
    if depth > MAX_DEPTH {
        return;
    }
    if let Some(target) = schema["$ref"].as_str().and_then(|r| r.strip_prefix('#')) {
        if let Some(resolved) = root.pointer(target) {
            alternatives(root, resolved, out, depth + 1);
        }
        return;
    }
    out.push(schema);
    for key in ["oneOf", "anyOf", "allOf"] {
        for branch in schema[key].as_array().into_iter().flatten() {
            alternatives(root, branch, out, depth + 1);
        }
    }
}

fn published(root: &Value, schema: &Value, key: &str) -> bool {
    let mut all = Vec::new();
    alternatives(root, schema, &mut all, 0);
    all.iter().any(|s| s["properties"].get(key).is_some())
}

fn walk(root: &Value, schema: &Value, input: &Value, depth: usize) -> Value {
    let mut all = Vec::new();
    alternatives(root, schema, &mut all, 0);
    // Even an apparent public reference or a malformed numeric input can
    // be a credential in a write-only field.
    if all.iter().any(|s| s["writeOnly"] == true) {
        return json!(REDACTED);
    }
    let allows = |kind: &str| {
        all.iter().any(|s| {
            s["type"] == kind
                || s["type"]
                    .as_array()
                    .is_some_and(|kinds| kinds.iter().any(|v| v == kind))
        })
    };
    match input {
        _ if depth > MAX_DEPTH => json!(REDACTED),
        Value::Null => Value::Null,
        Value::Bool(_) if allows("boolean") => input.clone(),
        Value::Number(n)
            if allows("number") || (allows("integer") && (n.is_i64() || n.is_u64())) =>
        {
            input.clone()
        }
        Value::Bool(_) | Value::Number(_) => json!(REDACTED),
        Value::String(text) => {
            let literal = all.iter().any(|s| {
                s["const"] == *input
                    || s["enum"]
                        .as_array()
                        .is_some_and(|values| values.contains(input))
            });
            if literal || all.iter().any(|s| reference(s, text)) {
                input.clone()
            } else {
                json!(REDACTED)
            }
        }
        Value::Array(items) => {
            let item_schema = all
                .iter()
                .map(|s| &s["items"])
                .find(|s| !s.is_null())
                .unwrap_or(&Value::Null);
            let mut out: Vec<_> = items
                .iter()
                .take(MAX_ITEMS)
                .map(|item| walk(root, item_schema, item, depth + 1))
                .collect();
            if items.len() > MAX_ITEMS {
                out.push(json!(format!("[{} more]", items.len() - MAX_ITEMS)));
            }
            Value::Array(out)
        }
        Value::Object(fields) => {
            let mut out = Map::new();
            let mut hidden = 0_usize;
            for (key, value) in fields {
                let field = all
                    .iter()
                    .map(|s| &s["properties"][key])
                    .find(|s| !s.is_null());
                match field {
                    Some(field) => {
                        out.insert(key.clone(), walk(root, field, value, depth + 1));
                    }
                    None => hidden += 1,
                }
            }
            if hidden > 0 {
                out.insert("redacted_keys".into(), json!(hidden));
            }
            Value::Object(out)
        }
    }
}

// A string shaped like an ID can still be a password, a one-time code or
// someone's message. Require a matching ID schema as well as a canonical ID.
fn reference(schema: &Value, text: &str) -> bool {
    let prefix = schema["pattern"]
        .as_str()
        .and_then(|pattern| pattern.strip_prefix('^'))
        .and_then(|pattern| pattern.split_once('_'))
        .map(|(prefix, _)| prefix);
    match prefix {
        Some("net") => text.parse::<atoll_types::NetworkId>().is_ok(),
        Some("nod") => text.parse::<atoll_types::NodeId>().is_ok(),
        Some("grp") => text.parse::<atoll_types::GroupId>().is_ok(),
        Some("tpl") => text.parse::<atoll_types::TemplateId>().is_ok(),
        Some("ins") => text.parse::<atoll_types::InstanceId>().is_ok(),
        Some("rel") => text.parse::<atoll_types::ReleaseId>().is_ok(),
        Some("cnt") => text.parse::<atoll_types::ContentId>().is_ok(),
        _ => false,
    }
}

/// Result of an audited request.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    /// A mutation committed or a privileged read succeeded.
    Success,
    /// Authentication or authorization failed.
    Denied,
    /// The operation failed for another reason.
    Failed,
}

/// Allowlisted metadata. Never include request bodies, results, or error messages.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AuditMetadata {
    /// Declared risk of the operation.
    pub risk: Option<Risk>,
    /// Reviewed plan for a managed mutation.
    pub plan_id: Option<PlanId>,
    /// Fingerprint of the reviewed plan.
    pub digest: Option<String>,
    /// Opaque identifier of the staff member who approved a protected action.
    pub approved_by: Option<String>,
    /// They took back a decision that they had made themselves. Absent
    /// otherwise.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub own_decision: bool,
    /// Stable error category for an unsuccessful attempt.
    pub reason: Option<ErrorCode>,
    /// Redacted arguments of a call through an agent surface.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<AuditRequest>,
}

/// One immutable, redacted record in commit order.
#[derive(Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AuditRow {
    /// Opaque identifier of the acting principal.
    pub actor: String,
    /// Which type of identity acted.
    pub kind: PrincipalKind,
    /// Opaque reference to the delegation, if applicable.
    pub delegation: Option<String>,
    /// Registered operation name.
    pub operation: String,
    /// Authorization scope under which access was checked.
    pub scope: String,
    /// Opaque resource reference or resource class.
    pub target: String,
    /// Identifier shared with the operation result and related events.
    pub request_id: OperationId,
    /// UTC time of the event.
    pub timestamp: Timestamp,
    /// Whether the action succeeded, was denied, or otherwise failed.
    pub outcome: Outcome,
    /// Reviewed plan and redacted decision details.
    pub metadata: AuditMetadata,
}

/// Exact-match filters combined with AND, in reverse commit order. A bounded
/// scan can return a short or empty page. Follow the cursor until it is absent.
#[derive(Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct AuditQuery {
    /// Opaque actor identifier.
    pub actor: Option<String>,
    /// Principal type.
    pub kind: Option<PrincipalKind>,
    /// Opaque delegation reference.
    pub delegation: Option<String>,
    /// Registered operation name.
    pub operation: Option<String>,
    /// Exact authorization scope.
    pub scope: Option<String>,
    /// Opaque target reference.
    pub target: Option<String>,
    /// Request to trace.
    pub request_id: Option<OperationId>,
    /// Result category.
    pub outcome: Option<Outcome>,
    /// Inclusive UTC lower bound.
    pub from: Option<Timestamp>,
    /// Exclusive UTC upper bound.
    pub until: Option<Timestamp>,
    /// Maximum records to return, from 1 to 100. Defaults to 50.
    #[schemars(range(min = 1, max = 100))]
    pub limit: Option<u16>,
    /// Only committed changes, without the reads between them. What the
    /// installation does on its own all day is left out, such as heartbeats,
    /// logins and finished jobs.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub changes: Option<bool>,
    /// Continuation returned for the same filters.
    pub cursor: Option<Cursor>,
}

/// A machine-readable page for export, using the same filters and bounded
/// continuation as inspection. Every page requires an independent export grant.
#[derive(Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(transparent)]
pub struct AuditExport(pub AuditQuery);

// Keep selectors, staff references, scope and approval metadata out of diagnostics.
impl std::fmt::Debug for AuditQuery {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuditQuery")
            .field("limit", &self.limit)
            .finish_non_exhaustive()
    }
}

impl std::fmt::Debug for AuditRow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuditRow")
            .field("kind", &self.kind)
            .field("outcome", &self.outcome)
            .field("metadata", &self.metadata)
            .finish_non_exhaustive()
    }
}

impl std::fmt::Debug for AuditMetadata {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuditMetadata")
            .field("risk", &self.risk)
            .field("reason", &self.reason)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redaction_keeps_shape_and_safe_scalars_only() {
        let schema = json!({
            "type": "object",
            "properties": {
                "name": {"type": "string"},
                "kind": {"$ref": "#/$defs/Kind"},
                "network_id": schemars::schema_for!(atoll_types::NetworkId),
                "player": schemars::schema_for!(atoll_types::players::PlayerRef),
                "count": {"type": "integer"},
                "labels": {"type": "array", "items": {"type": "string"}},
                "extra": {"type": "object", "additionalProperties": true},
            },
            "$defs": {"Kind": {"oneOf": [{"const": "lobby"}, {"const": "game"}]}},
        });
        let network = atoll_types::NetworkId::generate().to_string();
        let player = atoll_types::players::PlayerRef::generate().to_string();
        let input = json!({
            "name": "secret-marker", "kind": "lobby", "network_id": network,
            "player": player, "count": 3, "labels": vec!["x"; 10],
            "extra": {"password": "hunter2"}, "unknown": "value",
        });
        let redacted = redact(&schema, &input);
        assert_eq!(redacted["name"], REDACTED);
        assert_eq!(redacted["kind"], "lobby");
        assert_eq!(redacted["network_id"], json!(network));
        assert_eq!(redacted["player"], REDACTED);
        assert_eq!(redacted["count"], 3);
        assert_eq!(redacted["labels"].as_array().unwrap().len(), MAX_ITEMS + 1);
        assert_eq!(redacted["extra"], json!({"redacted_keys": 1}));
        assert_eq!(redacted["redacted_keys"], 1);
        let text = redacted.to_string();
        for marker in ["secret-marker", "hunter2", "password", "unknown", &player] {
            assert!(!text.contains(marker), "{marker}");
        }
        // Oversized redactions fall back to the list of published field names.
        let fields: Map<String, Value> = (0..200)
            .map(|i| (format!("field_{i:03}"), json!({"type": "integer"})))
            .collect();
        let wide = json!({"type": "object", "properties": fields});
        let input: Map<String, Value> = (0..200)
            .map(|i| (format!("field_{i:03}"), json!(u64::MAX)))
            .collect();
        let bounded = redact(&wide, &Value::Object(input));
        assert_eq!(bounded["truncated"], true);
        assert_eq!(bounded["fields"].as_array().unwrap().len(), 32);
        assert!(serde_json::to_vec(&bounded).unwrap().len() <= MAX_BYTES);
    }

    #[test]
    fn malformed_and_denied_requests_cannot_pass_secret_values_as_opaque_ids() {
        let schema = json!({
            "properties": {
                "message": {"type":"string"},
                "code": {"type":"string"},
                "account": schemars::schema_for!(atoll_types::AccountId),
                "network": {"$ref":"#/$defs/NetworkId"},
                "private": {"type":"array","items":{"type":"string"}},
                "count": {"type":["integer","null"]},
            },
            "$defs": {"NetworkId": schemars::schema_for!(atoll_types::NetworkId)},
        });
        let network = atoll_types::NetworkId::generate();
        let input = json!({
            "message": network,
            "code": 123456,
            "account": atoll_types::AccountId::generate(),
            "network": atoll_types::GroupId::generate(),
            "private": [network, 123456, true],
            "count": 3,
        });
        assert_eq!(
            redact(&schema, &input),
            json!({
                "message":REDACTED, "code":REDACTED, "account":REDACTED, "network":REDACTED,
                "private":[REDACTED, REDACTED, REDACTED], "count":3,
            })
        );
        let valid = json!({"network":network});
        assert_eq!(redact(&schema, &valid), valid);
    }
}
