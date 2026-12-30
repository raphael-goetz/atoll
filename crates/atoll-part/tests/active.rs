//! A checked snapshot no longer depends on the original folders.
#![cfg(test)]

use atoll_part::ActiveSet;

#[test]
fn active_files_survive_disappearance_of_the_source() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().canonicalize().unwrap();
    std::fs::write(
        folder.join("part.toml"),
        r#"
format = 1
id = "events.lobby"
version = "1.0.0"
host = "^1"
rights = ["content.read"]
provide = [{ id = "events.words", kind = "texts", file = "en.json" }]
"#,
    )
    .unwrap();
    let text = br#"{"hello":"Welcome"}"#;
    std::fs::write(folder.join("en.json"), text).unwrap();
    let active = ActiveSet::from_folders(7, &[folder]).unwrap();
    dir.close().unwrap();
    assert_eq!(active.generation(), 7);
    let (owner, item) = active.contribution("events.words").unwrap();
    assert_eq!(owner.manifest.id, "events.lobby");
    assert!(owner.grants.contains("content.read"));
    assert_eq!(owner.file(&item.file).unwrap(), text);
    assert!(owner.file("../other").is_err());
}
