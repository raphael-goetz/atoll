//! Check complete sets through the local CLI, including replacement providers.

#![cfg(test)]

use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use serde_json::{Value, json};

fn part(parent: &Path, id: &str, body: &str) -> PathBuf {
    // The folder name is independent of the public, underscore-only ID.
    let path = parent.join(id.replace('_', "-"));
    fs::create_dir(&path).unwrap();
    fs::write(
        path.join("part.toml"),
        format!("format=1\nid='{id}'\nversion='1.0.0'\nhost='^1'\n{body}\n"),
    )
    .unwrap();
    path.canonicalize().unwrap()
}

fn check(root: &Path, with: &[&Path]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_atoll"));
    command
        .env_remove("ATOLL_SERVER")
        .env_remove("ATOLL_TOKEN")
        .env_remove("ATOLL_SESSION")
        .env_remove("ATOLL_RUNTIME_LINK")
        .env("HOME", concat!(env!("CARGO_TARGET_TMPDIR"), "/signed-out"))
        .args(["--json", "part", "check"])
        .arg(root);
    for folder in with {
        command.arg("--with").arg(folder);
    }
    command
}

fn report(command: &mut Command) -> Value {
    let output = command.output().unwrap();
    assert!(output.status.success(), "{output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

fn errors(root: &Path, with: &[&Path]) -> Value {
    let output = check(root, with).output().unwrap();
    assert_eq!(output.status.code(), Some(7), "{output:?}");
    assert!(output.stdout.is_empty());
    let report: Value = serde_json::from_slice(&output.stderr).unwrap();
    let problems = report["problems"].as_array().unwrap();
    assert!(!problems.is_empty());
    for problem in problems {
        assert!(problem["file"].as_str().is_some_and(|s| !s.is_empty()));
        assert!(problem["line"].as_u64().unwrap() > 0);
    }
    report
}

#[test]
fn with_resolves_transitive_folders_in_any_order_and_locks_their_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let base = part(dir.path(), "team.base_types", "");
    let middle = part(
        dir.path(),
        "team.item_list",
        "require=[{id='team.base_types',version='^1'}]",
    );
    let root = part(
        dir.path(),
        "team.shop_page",
        "require=[{id='team.item_list',version='^1'}]",
    );
    let first = report(&mut check(&root, &[&middle, &base]));
    let second = report(&mut check(&root, &[&base, &middle]));
    assert_eq!(first, second);
    assert_eq!(
        first["order"],
        json!(["team.base_types", "team.item_list", "team.shop_page"])
    );
    assert!(first.get("skipped").is_none());
    let lock = report(check(&root, &[&middle, &base]).arg("--lock"));
    assert_eq!(lock["dependencies"]["team.item_list"]["version"], "1.0.0");
    assert_eq!(lock, report(check(&root, &[&base, &middle]).arg("--lock")));
    fs::write(base.join("notes.txt"), "A new build").unwrap();
    let changed = report(check(&root, &[&base, &middle]).arg("--lock"));
    assert_ne!(lock["dependencies"], changed["dependencies"]);
    for path in [root, middle, base] {
        assert!(!path.join("part.lock").exists());
    }
}

#[test]
fn missing_transitive_requirements_are_named_in_both_argument_orders() {
    let dir = tempfile::tempdir().unwrap();
    let left = part(
        dir.path(),
        "team.prizes",
        "require=[{id='team.prize_types',version='^1'}]",
    );
    let right = part(dir.path(), "team.labels", "");
    let root = part(
        dir.path(),
        "team.shop",
        "require=[{id='team.prizes',version='^1'},{id='team.labels',version='^1'}]",
    );
    for (a, b) in [(&left, &right), (&right, &left)] {
        let report = errors(&root, &[a, b]);
        assert!(report.to_string().contains("team.prize_types"), "{report}");
    }
}

#[test]
fn two_folders_cannot_claim_one_contribution() {
    let dir = tempfile::tempdir().unwrap();
    let owner = |id| {
        let folder = part(
            dir.path(),
            id,
            "provide=[{kind='texts',id='team.item_names',file='names.json'}]",
        );
        fs::write(folder.join("names.json"), r#"{"title":"Items"}"#).unwrap();
        folder
    };
    let left = owner("team.first");
    let right = owner("team.second");
    let root = part(
        dir.path(),
        "team.shop",
        "require=[{id='team.first',version='^1'},{id='team.second',version='^1'}]",
    );
    let report = errors(&root, &[&left, &right]);
    assert!(report.to_string().contains("team.item_names"), "{report}");
}

#[test]
fn a_stand_in_supplies_the_type_referenced_by_the_consumer() {
    let dir = tempfile::tempdir().unwrap();
    let root = part(
        dir.path(),
        "team.inventory",
        "require=[{id='team.awards',version='^2'}]\n\
         provide=[{kind='type',id='team.prize_slot',file='slot.json'}]",
    );
    fs::write(
        root.join("slot.json"),
        r#"{"version":1,"json_schema":{"type":"object","properties":{"prize":{"type":"string"}}},
            "references":{"/prize":"team.prize_type"}}"#,
    )
    .unwrap();
    let replacement = part(
        dir.path(),
        "team.alternative",
        "stands-in={id='team.awards',version='2.1.0'}\n\
         provide=[{kind='type',id='team.prize_type',file='prize.json'}]",
    );
    fs::write(
        replacement.join("prize.json"),
        r#"{"version":1,"json_schema":{"type":"object","properties":{}}}"#,
    )
    .unwrap();
    let result = report(&mut check(&root, &[&replacement]));
    assert_eq!(result["id"], "team.inventory");
    assert_eq!(
        result["order"],
        json!(["team.alternative", "team.inventory"])
    );
    let incomplete = part(
        dir.path(),
        "team.incomplete",
        "stands-in={id='team.awards',version='2.1.0'}",
    );
    let report = errors(&root, &[&incomplete]);
    assert!(report.to_string().contains("slot.json"), "{report}");
}

#[test]
fn records_and_facts_do_not_imply_a_payment_or_an_alarm() {
    let dir = tempfile::tempdir().unwrap();
    let root = part(
        dir.path(),
        "team.guild",
        r#"rights=["team.members.read"]
[[provide]]
kind="state"
id="team.members"
file="members.json"
key=[{name="guild_id",kind="text"},{name="member_id",kind="player"}]
retention_days=30
[[provide]]
kind="fact"
id="team.is_member"
file="member.json"
"#,
    );
    fs::write(
        root.join("members.json"),
        r#"{"version":1,"json_schema":{"type":"object","required":["active"],
        "additionalProperties":false,"properties":{"active":{"type":"boolean"}}}}"#,
    )
    .unwrap();
    fs::write(
        root.join("member.json"),
        r#"{"version":1,"state":"team.members","field":"/active","right":"team.members.read"}"#,
    )
    .unwrap();
    let result = report(&mut check(&root, &[]));
    assert_eq!(result["pending"], json!([]));
    assert_eq!(
        result["available"],
        json!([
            "Check the folder and verify file digests",
            "Evaluate facts from permitted records",
            "Install, update and remove parts",
            "Store and update records by key"
        ])
    );
}
