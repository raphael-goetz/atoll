//! Offline checks use the same public names as the running host.

#![cfg(test)]

use atoll_part::{parse, resolve};

fn check(body: &str) -> Result<atoll_part::Resolution, Vec<atoll_part::Problem>> {
    let source = format!("format=1\nid='demo.parts'\nversion='1.0.0'\nhost='^1'\n{body}");
    resolve(&[parse(&source).unwrap()])
}

#[test]
fn operation_names_cannot_shadow_the_host_or_its_mcp_spelling() {
    for name in ["kraken.entry.get", "kraken.entry_get", "atoll.unknown"] {
        let errors = check(&format!(
            "[[provide]]\nkind='operation'\nid='{name}'\nfile='get.json'"
        ))
        .unwrap_err();
        assert!(
            errors
                .iter()
                .any(|e| e.message.contains("MCP") || e.message.contains("unused public name"))
        );
    }
}

#[test]
fn a_service_can_only_pin_a_real_type_with_the_read_right() {
    let declaration = "rights=['content.read']\n[[provide]]\nkind='service'\nid='demo.steps'\nfile='run.wasm'\ndefinitions=['atoll.map']\nfunctions={show={}}";
    check(declaration).unwrap();
    for invalid in ["atoll.missing", "kraken.entry.get", "atoll.text"] {
        let errors = check(&declaration.replace("atoll.map", invalid)).unwrap_err();
        assert!(errors.iter().any(|e| e.message.contains(invalid)));
    }
    assert!(check(&declaration.replace("content.read", "demo.read")).is_err());
    assert!(
        check(&format!(
            "{declaration}\n[[provide]]\nkind='recipe'\nid='demo.steps.show'\nfile='show.json'"
        ))
        .is_err()
    );
}

#[test]
fn subscriptions_and_actions_check_the_name_kind_version_and_right() {
    use atoll_part::check;
    use std::fs;
    let dir = tempfile::tempdir().unwrap();
    let part = "format=1\nid='demo.parts'\nversion='1.0.0'\nhost='^1'\nrights=['content.read','messages.send','interactions.read']\nwords=[{name='greet',label='Say hello',entry='atoll.map'}]\n[[provide]]\nkind='recipe'\nid='demo.hello'\nfile='hello.json'";
    let recipe = r#"{"version":1,"on":{"event":"atoll.interaction.accepted","version":1,"word":"greet"},
        "inputs":{},"outputs":{},"connections":[],
        "steps":[{"id":"show","uses":"atoll.notify","constants":{"message":"Hello"}}]}"#;
    let inspect = |source: &str, body: &str| {
        fs::write(dir.path().join("part.toml"), source).unwrap();
        fs::write(dir.path().join("hello.json"), body).unwrap();
        check(dir.path())
    };
    inspect(part, recipe).unwrap();
    for invalid in [
        recipe.replace("atoll.notify", "atoll.unknown"),
        recipe.replace("atoll.notify", "atoll.text"),
        recipe.replace("accepted", "missing"),
        recipe.replace("atoll.interaction.accepted", "atoll.notify"),
        recipe.replace("accepted\",\"version\":1", "accepted\",\"version\":999"),
    ] {
        assert!(inspect(part, &invalid).is_err(), "{invalid}");
    }
    for right in ["messages.send", "interactions.read"] {
        assert!(inspect(&part.replace(right, "demo.read"), recipe).is_err());
    }
}

#[test]
fn operations_cannot_hide_a_write_or_change_the_functions_arguments() {
    use atoll_part::check_draft;
    use std::fs;
    let dir = tempfile::tempdir().unwrap();
    let part = r#"format=1
id="team.rules"
version="1.0.0"
host="^1"
rights=["team.read","messages.send"]
provide=[
 {kind="service",id="team.run",file="run.wasm",definitions=[],functions={show={inputs={item="atoll.text"}}}},
 {kind="operation",id="team.show",file="show.json"}
]"#;
    fs::write(dir.path().join("show.json"),r#"{"version":1,"summary":"Read a value","right":"team.read","risk":"read","uses":"team.run.show",
        "input":{"type":"object","properties":{"item":{"type":"string"}},"required":["item"]},
        "output":{"type":"object","properties":{}}}"#).unwrap();
    let inspect = |source: &str| {
        fs::write(dir.path().join("part.toml"), source).unwrap();
        check_draft(dir.path(), &[])
    };
    inspect(part).unwrap();
    for invalid in [
        part.replace("atoll.text", "atoll.number"),
        part.replace("show={inputs", "show={effects=['atoll.notify'],inputs"),
        part.replace("show={inputs", "missing={inputs"),
    ] {
        assert!(inspect(&invalid).is_err());
    }
    let file = dir.path().join("show.json");
    let schema = fs::read_to_string(&file).unwrap();
    // A JSON Schema can require a property without giving it any shape.
    for broken in [
        schema.replace(r#""item":{"type":"string"}"#, ""),
        schema.replace(r#"["item"]"#, r#"["item","missing"]"#),
    ] {
        fs::write(&file, broken).unwrap();
        assert!(inspect(part).is_err());
    }
}

#[test]
fn the_page_must_supply_every_required_operation_argument() {
    use atoll_part::check;
    use std::fs;
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("part.toml"),"format=1\nid='demo.parts'\nversion='1.0.0'\nhost='^1'\nrights=['content.read']\n[[provide]]\nkind='page'\nid='demo.page'\nfile='page.json'").unwrap();
    let page = r#"{"version":1,"title":"Preview","address":"preview",
        "reads":{"entry":{"operation":"kraken.entry.get","arguments":{"id":"selection.id"}}},
        "blocks":[{"id":"name","label":"Entry","widget":{"kind":"figure","read":"entry","field":"id"}}]}"#;
    let inspect = |body: &str| {
        fs::write(dir.path().join("page.json"), body).unwrap();
        check(dir.path())
    };
    inspect(page).unwrap();
    for invalid in [
        page.replace(r#""id":"selection.id""#, ""),
        page.replace(r#""id":"selection.id""#, r#""item":"selection.id""#),
    ] {
        let errors = inspect(&invalid).unwrap_err();
        assert!(
            errors
                .iter()
                .any(|e| e.line == 2 && e.message.contains("required argument id")),
            "{errors:?}"
        );
    }
}
