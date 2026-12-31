//! Translate a flat object schema into a command path and typed options.
//! Anything more complex remains available through `ops call --input`.

use std::{collections::BTreeSet, ffi::OsString};

use atoll_ops::Descriptor;
use atoll_types::{ApiError, OperationDescriptor, Scope};
use clap::{Arg, ArgMatches, Command, arg};
use serde_json::Value;

// Resolve the connection with the same option definitions as the final
// parser. Never contact a host while running an existing local command.
// Reject ambiguous selections before reading saved credentials.
fn selection<'a>(cli: &Command, argv: &'a [OsString]) -> Option<(&'a str, ArgMatches)> {
    let mut args = argv.iter().skip(1);
    let mut options = vec!["atoll"];
    let mut root = None;
    while let Some(arg) = args.next() {
        let word = arg.to_str()?;
        if word == "--" {
            return None;
        }
        if let Some(flag) = word.strip_prefix("--") {
            let (id, inline) = flag
                .split_once('=')
                .map_or((flag, false), |(id, _)| (id, true));
            if crate::remote::OPTIONS.contains(&id) {
                options.push(word);
                if !inline {
                    let value = args.next()?.to_str()?;
                    if value.starts_with('-') {
                        return None;
                    }
                    options.push(value);
                }
            } else if root.is_none() && word != "--json" {
                return None;
            }
        } else if root.is_none() {
            if !component(word) || cli.find_subcommand(word).is_some() {
                return None;
            }
            root = Some(word);
        }
    }
    let matches = Command::new("atoll")
        .args(crate::remote::leading_options())
        .try_get_matches_from(options)
        .ok()?;
    let scope: Scope = serde_json::from_str(matches.get_one::<String>("scope")?).ok()?;
    matches!(scope, Scope::Network(_)).then_some((root?, matches))
}

fn component(word: &str) -> bool {
    word != "help"
        && word.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
        && word
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
}

/// Extend only an unclaimed command branch of the selected network.
/// A descriptor never overrides a local command or changes its options.
pub(super) async fn discover(cli: Command, argv: &[OsString]) -> Result<Command, ApiError> {
    let Some((root, matches)) = selection(&cli, argv) else {
        return Ok(cli);
    };
    let Some(remote) = crate::remote::Remote::from_args(&matches)? else {
        return Ok(cli);
    };
    Ok(branch(cli, root, remote.descriptors().await?))
}

fn branch(mut cli: Command, root: &str, operations: Vec<OperationDescriptor>) -> Command {
    if cli.find_subcommand(root).is_some() {
        return cli;
    }
    let mut seen = BTreeSet::new();
    for op in operations {
        if op.name.len() > 96
            || op
                .name
                .split_once('.')
                .is_none_or(|(first, _)| first != root)
            || !op.name.split('.').all(component)
            || !seen.insert(op.name.clone())
        {
            continue;
        }
        let mut input = op.input_schema;
        let paged = input["properties"].get("cursor").is_some()
            && op.output_schema["properties"].get("next_cursor").is_some();
        if paged && let Some(fields) = input["properties"].as_object_mut() {
            fields.remove("cursor");
        }
        let Some(mut args) = arguments(&input, true) else {
            continue;
        };
        if paged {
            args.push(
                arg!(--cursor <HANDLE> "Continue a remote read")
                    .conflicts_with_all(["plan", "apply", "review"]),
            );
        }
        let summary: String = op.summary.chars().filter(|c| !c.is_control()).collect();
        cli = insert(cli, &op.name, &summary, args, true);
    }
    cli
}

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
    insert(cli, path, descriptor.summary, args, false)
}

fn insert(mut parent: Command, path: &str, summary: &str, args: Vec<Arg>, review: bool) -> Command {
    let (name, rest) = path.split_once('.').unwrap_or((path, ""));
    if parent.find_subcommand(name).is_none() {
        parent = parent.subcommand(
            Command::new(name.to_owned())
                .about(format!("Browse {name} operations"))
                .subcommand_required(true),
        );
    }
    parent.mut_subcommand(name, |child| {
        if rest.is_empty() {
            let child = child.about(summary.to_owned()).args(args);
            let child = if review {
                super::with_review(child)
            } else {
                super::with_modes(child)
            };
            crate::remote::options(child, &crate::remote::OPTIONS)
                .subcommand_required(false)
                .args_conflicts_with_subcommands(true)
                .subcommand_negates_reqs(true)
        } else {
            insert(child, rest, summary, args, review)
        }
    })
}

fn fields(schema: &Value) -> Option<Vec<Arg>> {
    arguments(schema, false)
}

fn arguments(schema: &Value, review: bool) -> Option<Vec<Arg>> {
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
        ) || (review && matches!(flag.as_str(), "review" | "approve-plan" | "idempotency-key"))
        {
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
                    .chars()
                    .filter(|c| !c.is_control() || *c == '\n')
                    .collect::<String>(),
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
            false,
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
    fn named_network_command_uses_the_declared_fields_and_keeps_cursors_out_of_input() {
        let schema: Value = serde_json::from_str(include_str!(
            "../../../examples/parts/beacon-quests/types/participation.json"
        ))
        .unwrap();
        let descriptor = OperationDescriptor {
            name: "trail.participation".into(),
            version: 1,
            summary: "Participation".into(),
            capability: schema["right"].as_str().unwrap().to_owned(),
            description: String::new(),
            risk: atoll_types::Risk::Read,
            idempotent: true,
            supports_plan: false,
            input_schema: schema["input"].clone(),
            output_schema: schema["output"].clone(),
        };
        let cli = Command::new("atoll").args(crate::remote::leading_options());
        let scope =
            serde_json::to_string(&Scope::Network(atoll_types::NetworkId::generate())).unwrap();
        let argv = [
            "atoll",
            "trail",
            "participation",
            "--quest",
            "beacon",
            "--scope",
            &scope,
            "--cursor",
            "next-page",
        ]
        .map(OsString::from);
        let (root, selectors) = selection(&cli, &argv).unwrap();
        assert_eq!(
            crate::remote::option(&selectors, "scope"),
            Some(scope.clone())
        );
        let mut cli = branch(cli, root, vec![descriptor]);
        let matches = cli.try_get_matches_from_mut(&argv).unwrap();
        crate::remote::check_leading(&cli, &matches).unwrap();
        let (name, args, input) = parse(&matches);
        assert_eq!(name, "trail.participation");
        assert_eq!(input, json!({"quest":"beacon"}));
        assert_eq!(args.get_one::<String>("cursor").unwrap(), "next-page");
        assert_eq!(crate::remote::option(&matches, "scope"), Some(scope));
    }

    #[test]
    fn existing_commands_and_ambiguous_connections_never_trigger_discovery() {
        let cli = Command::new("atoll").subcommand(Command::new("up"));
        let scope =
            serde_json::to_string(&Scope::Network(atoll_types::NetworkId::generate())).unwrap();
        let local = ["atoll", "--scope", &scope, "up"].map(OsString::from);
        assert!(selection(&cli, &local).is_none());
        let ambiguous =
            ["atoll", "--scope", &scope, "trail", "--scope", &scope].map(OsString::from);
        assert!(selection(&cli, &ambiguous).is_none());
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

#[cfg(test)]
mod network;
