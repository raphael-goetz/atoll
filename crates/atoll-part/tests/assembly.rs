//! A valid branch may collide with another branch at installation time.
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
