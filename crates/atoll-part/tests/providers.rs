//! A replacement keeps its own release and must fit every use of its contract.
use std::fs;

use atoll_part::{check, check_with, parse, resolve};

fn header(id: &str) -> String {
    format!("format=1\nid='{id}'\nhost='^1'\nversion='1.0.0'\n")
}

const ALIAS: &str = "stands-in={id='old.rules',version='2.1.0'}\n";
const DEP: &str = "[[require]]\nid='old.rules'\nversion='^2'\n";

#[test]
fn the_provider_has_an_independent_version_and_an_unambiguous_identity() {
    let provider = parse(&(header("new.rules") + ALIAS)).unwrap();
    let user = parse(&(header("owner.room") + DEP)).unwrap();
    let plan = resolve(&[user.clone(), provider.clone()]).unwrap();
    assert_eq!(plan.order, ["new.rules", "owner.room"]);
    assert_eq!(plan.providers["old.rules"], "new.rules");
    assert_eq!(plan.versions["new.rules"].to_string(), "1.0.0");
    for extra in [header("old.rules"), header("third.rules") + ALIAS] {
        assert!(resolve(&[provider.clone(), parse(&extra).unwrap()]).is_err());
    }
    let old = parse(&(header("new.rules") + &ALIAS.replace("2.1.0", "1.9.0"))).unwrap();
    assert!(resolve(&[user, old]).is_err());
}

#[test]
fn the_lock_pins_the_actual_provider_and_a_missing_or_mistyped_export_fails() {
    let folder = tempfile::tempdir().unwrap();
    let consumer = tempfile::tempdir().unwrap();
    let write =
        |path: &std::path::Path, name: &str, data: &str| fs::write(path.join(name), data).unwrap();
    let root = folder.path();
    let user = consumer.path();
    let provider = header("new.rules") + ALIAS;
    let export = "[[provide]]\nkind='recipe'\nid='old.select'\nfile='select.json'\n";
    write(
        user,
        "part.toml",
        &(header("owner.room") + DEP + &export.replace("old.select", "owner.room")),
    );
    let recipe = r#"{"version":1,"inputs":{"label":"atoll.text"},"outputs":{},"steps":[{"id":"show","uses":"old.select"}],"connections":[{"id":"text","from":"input.label","to":"show.label"}]}"#;
    write(user, "select.json", recipe);
    write(root, "part.toml", &provider);
    let inspect = || check_with(user, &[check(root).unwrap()]);
    assert!(
        inspect()
            .unwrap_err()
            .iter()
            .any(|e| e.message.contains("old.select"))
    );
    let child = recipe
        .replace("old.select", "atoll.notify")
        .replace("show.label", "show.message");
    write(
        root,
        "part.toml",
        &(provider + "rights=['messages.send']\n" + export),
    );
    write(root, "select.json", &child);
    assert_eq!(
        inspect().unwrap().lock.dependencies["old.rules"].provider,
        "new.rules"
    );
    write(root, "select.json", &child.replace("label", "another"));
    assert!(inspect().is_err());
}
