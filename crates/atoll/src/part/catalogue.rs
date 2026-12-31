//! Generate the offline contract from the same registry and content types as
//! the control plane. No network, stored grants or installed content enter it.

use anyhow::{Context, Result, ensure};
use atoll_game_host::Capability;
use atoll_kraken::builtin::BindingCatalog;
use atoll_ops::Registry;
use atoll_part::{Catalogue, HostItem, HostKind, Risk};
use serde_json::{Value, json};

/// Canonical bytes for both the command and its checked-in snapshot.
pub(super) fn render(registry: &Registry) -> Result<String> {
    let mut rendered = String::from("{\n");
    for (index, (name, item)) in generate(registry)?.into_iter().enumerate() {
        if index != 0 {
            rendered.push_str(",\n");
        }
        let mut value = serde_json::to_value(item)?;
        // Keep identical bytes even when another crate enables preserve_order.
        value.sort_all_objects();
        rendered.push_str("  ");
        rendered.push_str(&serde_json::to_string(&name)?);
        rendered.push_str(": ");
        rendered.push_str(&serde_json::to_string(&value)?);
    }
    rendered.push_str("\n}\n");
    Ok(rendered)
}

// The offline checker follows local references and array items for forms,
// checks required arguments, and checks the types and choices of constants.
// Preserve field names even when they coincide with schema keywords.
fn fields(schema: &Value) -> Value {
    let Some(object) = schema.as_object() else {
        return schema.clone();
    };
    let mut result = serde_json::Map::new();
    for (key, value) in object {
        let field = match key.as_str() {
            "properties" | "$defs" => {
                let Some(children) = value.as_object() else {
                    continue;
                };
                Value::Object(
                    children
                        .iter()
                        .map(|(name, child)| (name.clone(), fields(child)))
                        .collect(),
                )
            }
            "items" => fields(value),
            "$ref" | "type" | "required" | "enum" => value.clone(),
            _ => continue,
        };
        result.insert(key.clone(), field);
    }
    Value::Object(result)
}

fn generate(registry: &Registry) -> Result<Catalogue> {
    let read_right = |name: &str| {
        registry
            .descriptor(name)
            .filter(|op| op.risk == Risk::Read)
            .map(|op| op.capability)
            .with_context(|| format!("The catalogue needs a registered read named {name}"))
    };
    let content_read = read_right("kraken.entry.get")?;
    let results_read = read_right("game.results.list")?;
    let mut catalogue = Catalogue::new();
    let mut add = |name: &str, item: HostItem| -> Result<()> {
        ensure!(
            catalogue.insert(name.to_owned(), item).is_none(),
            "The public name {name} has two owners"
        );
        Ok(())
    };
    for operation in registry.all_descriptors() {
        add(
            operation.name,
            HostItem {
                kind: HostKind::Operation,
                version: operation.version,
                right: Some(operation.capability.into()),
                risk: Some(operation.risk),
                input: fields(&operation.input_schema),
                output: Value::Null,
            },
        )?;
    }
    // Reserve projection names at part-check time too, before a conflicting
    // declaration could make the network's event catalogue ambiguous.
    for event in registry.builtin_events() {
        let mut output = event.schema().clone();
        if let Some(schema) = output.as_object_mut() {
            schema.remove("$schema");
            schema.remove("title");
        }
        add(
            event.name(),
            HostItem {
                kind: HostKind::Event,
                version: event.version(),
                right: Some(event.right().into()),
                risk: None,
                input: Value::Bool(false),
                output,
            },
        )?;
    }
    for definition in BindingCatalog::default().schemas() {
        add(
            &definition.id,
            HostItem {
                kind: HostKind::Type,
                version: definition.version,
                right: Some(content_read.into()),
                risk: None,
                input: Value::Bool(false),
                output: fields(&definition.json_schema),
            },
        )?;
    }
    // These are the host's public service contracts. Every consumer, including
    // the offline checker, gets the same descriptions as an outside author.
    for (name, kind, right, schema) in service_types(content_read, results_read) {
        add(
            name,
            HostItem {
                kind,
                version: 1,
                right: right.map(str::to_owned),
                risk: None,
                input: Value::Bool(false),
                output: schema,
            },
        )?;
    }
    for (name, right, record) in [
        ("atoll.change", None, "change"),
        ("atoll.pay", Some("rewards.settle"), "payment"),
        ("atoll.publish", Some("events.publish"), "publication"),
        ("atoll.transfer", Some("money.move"), "transfer"),
        ("atoll.reverse", Some("money.move"), "reversal"),
        ("atoll.wake", Some("clock.schedule"), "wake"),
        ("atoll.request", Some("operations.call"), "action"),
    ] {
        add(
            name,
            HostItem {
                kind: HostKind::Effect,
                version: 1,
                right: right.map(str::to_owned),
                risk: Some(Risk::Write),
                input: json!({"x-atoll-wit":format!("atoll:service/handler@0.1.0#{record}")}),
                output: Value::Bool(false),
            },
        )?;
    }
    // Keep game capabilities distinct from similarly named content families.
    // Their names are the actual interfaces the match host can grant.
    for capability in Capability::ALL {
        let interface = capability.interface();
        let name = format!("atoll.capability.{}", interface.replace('-', "_"));
        let version = atoll_game_host::WIT_VERSION;
        add(
            &name,
            HostItem {
                kind: HostKind::Capability,
                version: 1,
                right: None,
                risk: None,
                input: json!({"x-atoll-wit":format!("atoll:game/{interface}@{version}.0")}),
                output: Value::Bool(false),
            },
        )?;
    }
    add(
        "atoll.notify",
        HostItem {
            kind: HostKind::Action,
            version: 1,
            right: Some("messages.send".into()),
            risk: Some(Risk::Write),
            input: json!({
                "type":"object", "additionalProperties":false,
                "properties":{"message":{"type":"string","minLength":1,"x-atoll-type":"atoll.text"}},
                "required":["message"]
            }),
            output: json!({"type":"object","properties":{},"additionalProperties":false}),
        },
    )?;
    Ok(catalogue)
}

type ServiceType = (&'static str, HostKind, Option<&'static str>, Value);

fn service_types(
    content_read: &'static str,
    results_read: &'static str,
) -> impl IntoIterator<Item = ServiceType> {
    // The host carries the two opaque values across recipe edges. Their full
    // signatures live in the public WIT world, never in user-supplied JSON.
    let wit = |name: &str| {
        json!({
            "type":"object", "readOnly":true,
            "x-atoll-wit":format!("atoll:service/handler@0.1.0#{name}")
        })
    };
    let id = json!({"type":"string","minLength":1});
    let counter = json!({"type":"integer","minimum":0,"maximum":u64::MAX});
    let entry = json!({
        "type":"object", "additionalProperties":false,
        "required":["entry","kind","schema","revision","release"],
        "properties":{
            "entry":id, "kind":id, "revision":id, "release":id,
            "schema":{"type":"integer","minimum":1,"maximum":u32::MAX}
        }
    });
    [
        (
            "atoll.boolean",
            HostKind::Value,
            None,
            json!({"type":"boolean"}),
        ),
        (
            "atoll.text",
            HostKind::Value,
            None,
            json!({"type":"string"}),
        ),
        ("atoll.list", HostKind::Value, None, json!({"type":"array"})),
        (
            "atoll.number",
            HostKind::Value,
            None,
            json!({"type":"number"}),
        ),
        (
            "atoll.player",
            HostKind::Value,
            None,
            json!({"type":"string","minLength":1,"description":"Opaque player identity supplied by the host."}),
        ),
        (
            "atoll.entry",
            HostKind::Value,
            None,
            json!({"type":"string","minLength":1,"description":"Permanent content entry ID."}),
        ),
        (
            "atoll.time",
            HostKind::Value,
            None,
            json!({
                "type":"integer", "minimum":0, "maximum":u64::MAX,
                "description":"Milliseconds since the Unix epoch in UTC."
            }),
        ),
        ("atoll.delivery", HostKind::Value, None, wit("delivery")),
        ("atoll.proposal", HostKind::Value, None, wit("proposal")),
        (
            "atoll.entry.released",
            HostKind::Event,
            Some(content_read),
            entry.clone(),
        ),
        (
            "atoll.entry.retired",
            HostKind::Event,
            Some(content_read),
            entry,
        ),
        (
            "atoll.clock.wake",
            HostKind::Event,
            Some("clock.schedule"),
            json!({
                "type":"object", "additionalProperties":false,
                "required":["name","body"],
                "properties":{"name":id,"body":{"type":"string"}}
            }),
        ),
        (
            "atoll.interaction.accepted",
            HostKind::Event,
            Some("interactions.read"),
            json!({
                "type":"object", "additionalProperties":false,
                "required":["action","entry"],
                "properties":{"action":id,"entry":id,"map":id,"place":id}
            }),
        ),
        (
            "atoll.figure.clicked",
            HostKind::Event,
            Some("interactions.read"),
            json!({
                "type":"object", "additionalProperties":false,
                "required":["figure"], "properties":{"figure":id}
            }),
        ),
        (
            "atoll.round.confirmed",
            HostKind::Event,
            Some(results_read),
            json!({
                "type":"object", "additionalProperties":false,
                "required":["map","outcome"],
                "properties":{
                    "game":id, "map":id,
                    "outcome":{"type":"string","enum":["win","loss","draw","aborted"]}
                }
            }),
        ),
        (
            "atoll.round.result",
            HostKind::Evidence,
            Some(results_read),
            json!({
                "type":"object", "additionalProperties":false,
                "required":["instance","generation","game","match","round","release"],
                "properties":{
                    "instance":id, "generation":counter, "game":id,
                    "match":counter, "round":counter, "release":id
                }
            }),
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_catalogue_matches_registered_operations_and_builtin_types() {
        let registry = atoll_auth::registry().unwrap();
        let rendered = render(&registry).unwrap();
        let snapshot = include_str!("../../../atoll-part/catalogue.json");
        assert!(
            rendered == snapshot,
            "The host contracts changed. Review the output of atoll part catalogue and update crates/atoll-part/catalogue.json"
        );
        let saved = atoll_part::catalogue().unwrap();
        assert_eq!(rendered.lines().count(), saved.len() + 2);
        assert!(*saved == generate(&registry).unwrap());
        for event in registry.builtin_events() {
            let item = &saved[event.name()];
            assert_eq!(item.kind, HostKind::Event);
            assert_eq!(item.right.as_deref(), Some(event.right()));
            assert_eq!(item.version, event.version());
            assert_eq!(item.output["additionalProperties"], false);
        }
        assert!(!saved.contains_key("part.public"));
        let get = &saved["kraken.entry.get"];
        assert_eq!(get.kind, HostKind::Operation);
        assert_eq!(get.risk, Some(Risk::Read));
        assert_eq!(get.right.as_deref(), Some("content.read"));
        assert!(
            get.input["required"]
                .as_array()
                .unwrap()
                .iter()
                .any(|key| key == "id")
        );
        for id in ["atoll.map", "atoll.reward"] {
            assert_eq!(saved[id].kind, HostKind::Type);
            assert_eq!(saved[id].output["type"], "object");
        }
        assert_eq!(saved["atoll.item"].kind, HostKind::Type);
        assert_eq!(saved["atoll.round.result"].kind, HostKind::Evidence);
        let confirmed = &saved["atoll.round.confirmed"];
        assert_eq!(confirmed.kind, HostKind::Event);
        assert_eq!(confirmed.right.as_deref(), Some("players.read"));
        assert_eq!(confirmed.output["additionalProperties"], false);
    }

    #[test]
    fn form_fields_keep_local_references_and_arguments_named_like_annotations() {
        let schema = json!({
            "title": "Title",
            "required":["description"],
            "properties":{
                "description":{"type":"string","enum":["first","last"]},
                "title":{"type":"array","items":{"$ref":"#/$defs/Row"}}
            },
            "$defs":{"Row":{"properties":{"id":{"type":"string","description":"Permanent"}},"required":["id"]}}
        });
        let result = fields(&schema);
        assert!(result.get("title").is_none());
        assert_eq!(result["properties"], schema["properties"]);
        assert_eq!(result["required"], schema["required"]);
        assert_eq!(
            result["$defs"]["Row"]["properties"]["id"],
            json!({"type":"string"})
        );
        assert_eq!(result["$defs"]["Row"]["required"], json!(["id"]));
    }

    #[test]
    fn match_requirements_name_real_interfaces_separately_from_content() {
        let saved = atoll_part::catalogue().unwrap();
        assert_eq!(saved["atoll.sound"].kind, HostKind::Type);
        let world = include_str!("../../../atoll-game-sdk/wit/game.wit");
        for capability in Capability::ALL {
            let interface = capability.interface();
            let name = format!("atoll.capability.{}", interface.replace('-', "_"));
            let item = &saved[&name];
            assert_eq!(item.kind, HostKind::Capability);
            assert!(world.contains(&format!("interface {interface} {{")));
            assert_eq!(
                item.input["x-atoll-wit"],
                format!("atoll:game/{interface}@0.1.0")
            );
        }
    }

    #[test]
    fn settlement_and_clock_contracts_declare_their_rights_and_evidence() {
        let saved = atoll_part::catalogue().unwrap();
        let world = include_str!("../../../atoll-game-sdk/wit/service/service.wit");
        for item in saved.values().filter(|item| item.kind == HostKind::Effect) {
            let record = item.input["x-atoll-wit"]
                .as_str()
                .unwrap()
                .strip_prefix("atoll:service/handler@0.1.0#")
                .unwrap();
            assert!(world.contains(&format!("record {record} {{")));
        }
        for (name, right) in [
            ("atoll.pay", "rewards.settle"),
            ("atoll.transfer", "money.move"),
            ("atoll.reverse", "money.move"),
            ("atoll.wake", "clock.schedule"),
        ] {
            assert_eq!(saved[name].kind, HostKind::Effect);
            assert_eq!(saved[name].right.as_deref(), Some(right));
        }
        assert_eq!(saved["atoll.change"].right, None);
        assert_eq!(
            saved["atoll.notify"].input["properties"]["message"]["x-atoll-type"],
            "atoll.text"
        );
        for name in [
            "atoll.entry.released",
            "atoll.entry.retired",
            "atoll.clock.wake",
        ] {
            assert_eq!(saved[name].kind, HostKind::Event);
            assert_eq!(saved[name].output["additionalProperties"], false);
        }
        let evidence = &saved["atoll.round.result"].output;
        for field in [
            "instance",
            "generation",
            "game",
            "match",
            "round",
            "release",
        ] {
            assert!(
                evidence["required"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|key| key == field)
            );
        }
    }
}
