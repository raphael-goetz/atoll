//! A valid branch may collide with another branch at installation time.

#![cfg(test)]

use std::fs;

use atoll_part::{check, check_with};
use tempfile::TempDir;

fn folder(id: &str, body: &str) -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("part.toml"),
        format!("format=1\nid='demo.{id}'\nversion='1.0.0'\nhost='^1'\n{body}"),
    )
    .unwrap();
    dir
}

#[test]
fn separate_pages_cannot_share_a_route_through_different_dependencies() {
    let page = |id: &str| {
        let dir = folder(
            id,
            &format!(
                "rights=['content.read']\n[[provide]]\nkind='page'\nid='demo.{id}_page'\nfile='page.json'"
            ),
        );
        fs::write(dir.path().join("page.json"),r#"{"version":1,"title":"Quest","address":"quests",
            "reads":{"list":{"operation":"kraken.entry.search"}},
            "blocks":[{"id":"total","label":"Quests","widget":{"kind":"figure","read":"list","field":"count"}}]}"#).unwrap();
        check(dir.path()).unwrap()
    };
    let root = folder(
        "root",
        "require=[{id='demo.one',version='*'},{id='demo.two',version='*'}]",
    );
    let errors = check_with(root.path(), &[page("one"), page("two")]).unwrap_err();
    assert!(
        errors.iter().any(|e| e.file == "demo.two/part.toml"
            && e.message.contains("quests")
            && e.message.contains("demo.one_page")),
        "{errors:?}"
    );
}

#[test]
fn two_independent_replacements_cannot_close_a_cycle_inside_dependencies() {
    let base = folder(
        "base",
        r#"rights=["messages.send"]
provide=[{kind="recipe",id="demo.a",file="a.json"},{kind="recipe",id="demo.b",file="b.json"}]"#,
    );
    for file in ["a.json", "b.json"] {
        fs::write(base.path().join(file),r#"{"version":1,"inputs":{"message":"atoll.text"},"outputs":{},
            "steps":[{"id":"send","uses":"atoll.notify"}],"connections":[{"id":"text","from":"input.message","to":"send.message"}]}"#).unwrap();
    }
    let base = check(base.path()).unwrap();
    let replace = |part: &str, first: &str, second: &str| {
        let dir = folder(
            part,
            &format!(
                "rights=['messages.send']\nrequire=[{{id='demo.base',version='*'}}]\n[[replace]]\nrecipe='demo.{first}'\nstep='send'\nwith='demo.{second}'"
            ),
        );
        check_with(dir.path(), std::slice::from_ref(&base)).unwrap()
    };
    let left = replace("left", "a", "b");
    let right = replace("right", "b", "a");
    let root = folder(
        "root",
        "require=[{id='demo.left',version='*'},{id='demo.right',version='*'}]",
    );
    let errors = check_with(root.path(), &[base, left, right]).unwrap_err();
    for id in ["left", "right"] {
        assert!(
            errors
                .iter()
                .any(|e| e.file == format!("demo.{id}/part.toml")
                    && e.line > 1
                    && e.message.contains("cycle")),
            "{errors:?}"
        );
    }
}

#[test]
fn replacing_a_step_does_not_inherit_the_original_owners_rights() {
    let dir = folder(
        "reader",
        "[[provide]]\nkind='recipe'\nid='demo.action'\nfile='show.json'",
    );
    fs::write(dir.path().join("show.json"),r#"{"version":1,"inputs":{},"outputs":{},"connections":[],"steps":[{"id":"show","uses":"atoll.notify","constants":{"message":"Hello"}}]}"#).unwrap();
    assert!(check(dir.path()).is_err());
}
