//! Copyable invocations use the same schema as the form. Never interpolate a
//! password, webhook address or other write-only value into an example.
use atoll_types::{NetworkId, OperationDescriptor, Scope};
use serde_json::{Value, json};

use super::schema::Form;

pub(super) struct Lines {
    pub cli: String,
    pub mcp: String,
    pub template: bool,
}

// Mirror the wire shape in atoll-mcp. Unions and fields that would collide
// with transport controls need a separate input object.
fn arguments(schema: &Value, input: Value) -> Value {
    if input.is_object()
        && schema["type"] == "object"
        && !schema["additionalProperties"].is_object()
        && schema["additionalProperties"] != true
        && ["mode", "plan_id", "approval_token", "cursor"]
            .iter()
            .all(|key| schema["properties"].get(key).is_none())
        && ["oneOf", "allOf", "anyOf", "patternProperties"]
            .iter()
            .all(|key| schema.get(key).is_none())
    {
        input
    } else {
        json!({"input": input})
    }
}

pub(super) fn lines(op: &OperationDescriptor, network: Option<NetworkId>, form: &Form) -> Lines {
    let (input, template, secret) = form.example();
    let mut cli = format!("atoll ops call {}", op.name);
    if let Some(id) = network {
        cli.push_str(&format!(" --scope '{}'", json!(Scope::Network(id))));
    }
    if op.supports_plan {
        cli.push_str(" --plan");
    }
    if secret {
        cli.push_str(" --input -");
    } else if input != json!({}) {
        // Single-quoted JSON is one POSIX shell argument, even when it
        // contains shell metacharacters, apostrophes or newlines.
        let escaped = input.to_string().replace('\'', "'\\''");
        cli.push_str(&format!(" --input '{escaped}'"));
    }
    let mut args = arguments(&op.input_schema, input);
    if op.supports_plan {
        args["mode"] = json!("plan");
    }
    Lines {
        cli,
        mcp: json!({"name": op.tool_name(), "arguments": args}).to_string(),
        template,
    }
}
