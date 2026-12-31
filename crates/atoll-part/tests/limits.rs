//! A small recipe must not allocate a huge connection graph while failing.

#![cfg(test)]

use atoll_part::recipe::{Execution, Ports, Recipe, Signature};
use serde_json::json;

fn ports(count: usize) -> Ports {
    (0..count)
        .map(|n| (format!("value{n}"), "demo.value".to_owned()))
        .collect()
}

fn recipe() -> Recipe {
    serde_json::from_value(json!({
        "version": 1, "inputs": {}, "outputs": {}, "connections": [],
        "steps": [{"id": "step", "uses": "demo.run"}]
    }))
    .unwrap()
}

#[test]
fn malformed_owners_and_ports_never_become_wire_keys() {
    let mut recipe = recipe();
    recipe.steps[0].id = "a".repeat(64 * 1024);
    recipe.outputs.insert("p".repeat(8192), "demo.value".into());
    let mut issues = Vec::new();
    recipe.validate(
        |_| panic!("An invalid step must not load a large signature"),
        &mut |key, message| {
            assert!(key.len() <= 96);
            assert!(message.len() < 256);
            issues.push(message.to_owned());
        },
    );
    assert_eq!(issues.len(), 2);
    assert!(issues.iter().any(|e| e.contains("step")));
    assert!(issues.iter().any(|e| e.contains("port")));
}

#[test]
fn all_ports_share_one_budget_even_without_connections() {
    let mut recipe = recipe();
    recipe.inputs = ports(512);
    let lookup = |_: &str| {
        Some(Signature {
            scope: Execution::Network,
            inputs: Ports::new(),
            outputs: ports(512),
        })
    };
    recipe.validate(lookup, &mut |_, message| panic!("{message}"));
    recipe.inputs.insert("extra".into(), "demo.value".into());
    let mut issues = Vec::new();
    recipe.validate(lookup, &mut |_, message| issues.push(message.to_owned()));
    assert_eq!(issues.len(), 1);
    assert!(issues[0].contains("1024 ports"));
}
