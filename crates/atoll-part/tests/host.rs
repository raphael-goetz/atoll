//! Offline checks use the same public names as the running host.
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
