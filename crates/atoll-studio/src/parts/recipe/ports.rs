//! Present compatible outputs as choices. The contract still checks the
//! whole graph, including cycles, before a plan can be requested.
use std::collections::BTreeMap;

use atoll_ui::{Checkbox, Choice, Select, TextField, TextKind};
use dioxus::prelude::*;
use serde_json::{Value, json};

use super::{
    Draft,
    model::{Input, connect, step},
    words,
};

pub(super) fn sources<'a>(doc: &'a Value, owner: &str) -> BTreeMap<&'a str, &'a str> {
    doc["connections"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|edge| {
            let (id, name) = edge["to"].as_str()?.split_once('.')?;
            (id == owner).then_some((name, edge["from"].as_str()?))
        })
        .collect()
}

pub(super) fn describe(source: &str) -> String {
    match source.split_once('.') {
        Some(("input", port)) => format!("{} from the start", words(port)),
        Some((id, port)) => format!("{} from {}", words(port), words(id)),
        None => words(source),
    }
}

fn candidates(state: &Draft, owner: &str, ty: &str) -> Vec<Choice> {
    let mut options = Vec::new();
    if let Some(inputs) = state.value["inputs"].as_object() {
        for (port, kind) in inputs {
            if kind == ty {
                let source = format!("input.{port}");
                options.push(Choice::new(&source, describe(&source)));
            }
        }
    }
    for row in state.value["steps"].as_array().into_iter().flatten() {
        let Some(id) = row["id"].as_str().filter(|id| *id != owner) else {
            continue;
        };
        let Some(sig) = row["uses"]
            .as_str()
            .and_then(|name| state.file.signatures.get(name))
        else {
            continue;
        };
        for (name, kind) in &sig.outputs {
            if kind == ty {
                let source = format!("{id}.{name}");
                options.push(Choice::new(&source, describe(&source)));
            }
        }
    }
    options
}

fn start(ty: &str) -> Option<Value> {
    match ty {
        "atoll.boolean" => Some(json!(false)),
        "atoll.number" | "atoll.time" => Some(json!(0)),
        "atoll.text" | "atoll.entry" => Some(json!("")),
        "atoll.list" => Some(json!([])),
        _ => None,
    }
}

#[component]
pub(super) fn Source(
    id: String,
    port: String,
    ty: String,
    mut draft: Signal<Draft>,
    disabled: bool,
) -> Element {
    let state = draft.read();
    let mut choices = candidates(&state, &id, &ty);
    let literal = step(&state.value, &id).and_then(|row| row["constants"].get(&port));
    let initial = (id != "output").then(|| start(&ty)).flatten();
    let current = if literal.is_some() {
        "constant"
    } else {
        sources(&state.value, &id)
            .get(port.as_str())
            .copied()
            .unwrap_or_default()
    };
    if initial.is_some() || literal.is_some() {
        choices.push(Choice::new("constant", "A fixed value"));
    }
    if current.is_empty() {
        choices.insert(
            0,
            Choice {
                id: String::new(),
                label: "Choose a source".into(),
                disabled: true,
            },
        );
    }
    let label = if id == "output" {
        format!("Recipe result · {}", words(&port))
    } else {
        words(&port)
    };
    let field = format!("source-{id}-{port}");
    let target = id.clone();
    let input = port.clone();
    let set = move |value| connect(&mut draft.write().value, &target, &input, value);
    let mut select = set.clone();
    let mut edit = set;
    rsx! {
        Select { id:field.clone(), label, value:current.to_owned(), options:choices, disabled,
            on_select:move |source:String| {
                if source == "constant" {
                    if let Some(value) = initial.clone() { select(Input::Constant(value)); }
                } else if !source.is_empty() { select(Input::Wire(source)); }
            }
        }
        if let Some(value) = literal {
            if ty == "atoll.boolean" {
                Checkbox { id:format!("{field}-value"), label:format!("{} is true", words(&port)),
                    checked:value == true, disabled, on_toggle:move |value| edit(Input::Constant(json!(value))) }
            } else {
                TextField { id:format!("{field}-value"), label:format!("{} value", words(&port)),
                    kind:if matches!(ty.as_str(), "atoll.number" | "atoll.time") { TextKind::Number } else { TextKind::Text },
                    value:value.as_str().map_or_else(||value.to_string(), str::to_owned), disabled,
                    on_edit:move |text:String| {
                        let value = match ty.as_str() {
                            "atoll.text" | "atoll.entry" => Value::String(text),
                            _ => serde_json::from_str(&text).unwrap_or(Value::String(text)),
                        };
                        edit(Input::Constant(value));
                    } }
            }
        }
    }
}
