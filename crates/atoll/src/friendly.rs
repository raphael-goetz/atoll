//! Translate a flat object schema into a command path and typed options.
//! Anything more complex remains available through `ops call --input`.

use std::collections::BTreeSet;

use atoll_ops::Descriptor;
use clap::{Arg, ArgMatches, Command};
use serde_json::Value;

pub(super) fn add(cli: Command, descriptor: &Descriptor) -> Command {
    let path = descriptor.name;
    if path.starts_with("ops.")
        || path.starts_with("mcp.")
        || path.starts_with("api.")
        || path.split('.').any(|s| s == "help")
    {
        return cli;
    }
    let Some(args) = fields(&descriptor.input_schema) else {
        return cli;
    };
    insert(cli, path, descriptor.summary, args)
}

fn insert(
    mut parent: Command,
    path: &'static str,
    summary: &'static str,
    args: Vec<Arg>,
) -> Command {
    let (name, rest) = path.split_once('.').unwrap_or((path, ""));
    if parent.find_subcommand(name).is_none() {
        parent = parent.subcommand(
            Command::new(name)
                .about(format!("Browse {name} operations"))
                .subcommand_required(true),
        );
    }
    parent.mut_subcommand(name, |child| {
        if rest.is_empty() {
            crate::remote::options(
                super::with_modes(child.about(summary).args(args)),
                &crate::remote::OPTIONS,
            )
            .subcommand_required(false)
            .args_conflicts_with_subcommands(true)
            .subcommand_negates_reqs(true)
        } else {
            insert(child, rest, summary, args)
        }
    })
}

fn fields(schema: &Value) -> Option<Vec<Arg>> {
    if schema["type"] != "object"
        || schema["additionalProperties"].is_object()
        || schema["additionalProperties"] == true
        || ["allOf", "oneOf", "anyOf", "patternProperties"]
            .iter()
            .any(|key| schema.get(key).is_some())
    {
        return None;
    }
    let required = schema["required"].as_array();
    let mut args = Vec::new();
    let mut flags = BTreeSet::new();
    for (name, property) in schema["properties"].as_object().into_iter().flatten() {
        let mut flag = name.replace('_', "-");
        if matches!(
            flag.as_str(),
            "help"
                | "version"
                | "json"
                | "plan"
                | "apply"
                | "dry-run"
                | "server"
                | "token"
                | "scope"
        ) {
            flag = format!("input-{flag}");
        }
        if flag.is_empty()
            || flag.starts_with('-')
            || !flag.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
            || !flags.insert(flag.clone())
        {
            return None;
        }
        let kind = scalar_type(schema, property)?;
        let mut arg = Arg::new(format!("input.{name}"))
            .long(flag)
            .required(required.is_some_and(|r| r.iter().any(|key| key == name)))
            .value_name(kind)
            .help(
                property["description"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
            )
            .value_parser(move |raw: &str| match kind {
                "STRING" => Ok(Value::String(raw.to_owned())),
                _ => serde_json::from_str(raw).map_err(|_| "expected a JSON scalar"),
            });
        if kind == "BOOL" {
            arg = arg.num_args(0..=1).default_missing_value("true");
        } else if kind != "STRING" {
            arg = arg.allow_negative_numbers(true);
        }
        args.push(arg);
    }
    Some(args)
}

fn scalar_type<'a>(schema: &'a Value, mut field: &'a Value) -> Option<&'static str> {
    // Schemars uses type arrays for nullable primitives and anyOf for nullable references.
    if let Some(alternatives) = field["anyOf"].as_array() {
        let mut choices = alternatives.iter().filter(|v| v["type"] != "null");
        field = choices.next()?;
        if choices.next().is_some() {
            return None;
        }
    }
    if let Some(reference) = field["$ref"].as_str() {
        field = schema.pointer(reference.strip_prefix('#')?)?;
    }
    let mut types = field["type"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_else(|| std::slice::from_ref(&field["type"]))
        .iter()
        .filter(|v| *v != "null");
    let kind = types.next()?.as_str()?;
    if types.next().is_some() {
        return None;
    }
    match kind {
        "string" => Some("STRING"),
        "boolean" => Some("BOOL"),
        "number" => Some("NUMBER"),
        "integer" => Some("INTEGER"),
        _ => None,
    }
}

pub(super) fn parse(mut args: &ArgMatches) -> (String, &ArgMatches, Value) {
    let mut path = Vec::new();
    while let Some((name, child)) = args.subcommand() {
        path.push(name);
        args = child;
    }
    let fields = args.ids().filter_map(|id| {
        let key = id.as_str().strip_prefix("input.")?;
        Some((key.to_owned(), args.get_one::<Value>(id.as_str())?.clone()))
    });
    (path.join("."), args, Value::Object(fields.collect()))
}

#[cfg(test)]
mod tests {
    use atoll_ops::{Mode, PlanId};
    use serde_json::json;

    use super::*;
    use crate::make_call;

    #[test]
    fn typed_flags_preserve_the_schema_names_and_mode() {
        let schema = json!({
            "type": "object",
            "$defs": { "Key": { "type": "string" } },
            "properties": {
                "group_key": { "$ref": "#/$defs/Key" },
                "delta": { "type": "integer" },
                "drain": { "type": ["boolean", "null"] },
                "plan": { "type": "string" }
            },
            "required": ["group_key"]
        });
        let cmd = insert(
            Command::new("atoll"),
            "group.size.change",
            "Scale",
            fields(&schema).unwrap(),
        );
        let plan_id = PlanId::generate();
        let args = cmd
            .try_get_matches_from([
                "atoll",
                "group",
                "size",
                "change",
                "--group-key",
                "001",
                "--delta",
                "-2",
                "--drain",
                "--input-plan",
                "example",
                "--apply",
                &plan_id.to_string(),
            ])
            .unwrap();
        let (name, args, input) = parse(&args);
        let call = make_call(args, input).unwrap();
        assert_eq!(name, "group.size.change");
        assert_eq!(
            call.input,
            json!({"group_key":"001", "delta":-2, "drain":true, "plan":"example"})
        );
        assert_eq!(call.mode, Mode::Apply);
        assert_eq!(call.plan_id, Some(plan_id));
    }

    #[test]
    fn nested_fields_and_ambiguous_names_stay_on_the_generic_command() {
        assert!(
            fields(&json!({"type": "object", "properties": {"a": {"type": "object"}}})).is_none()
        );
        assert!(
            fields(&json!({"type": "object", "properties": {
                "a_b": {"type": "string"}, "a-b": {"type": "integer"}
            }}))
            .is_none()
        );
    }
}
