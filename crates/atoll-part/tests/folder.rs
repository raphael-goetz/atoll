//! A lock travels with a folder and covers only the files inside it.

#![cfg(unix)]

use std::{fs, os::unix::fs::PermissionsExt};

use atoll_part::check;

const HEADER: &str = "format = 1\nid = 'demo.folder'\nversion = '1.0.0'\nhost = '^1'\n";

#[test]
fn a_lock_survives_transfer_and_mode_changes_but_not_line_ending_changes() {
    let source = tempfile::tempdir().unwrap();
    let target = tempfile::tempdir().unwrap();
    let from = source.path().canonicalize().unwrap();
    let to = target.path().canonicalize().unwrap();
    fs::write(from.join("part.toml"), HEADER).unwrap();
    fs::write(from.join("notes.txt"), "A\nB\n").unwrap();
    let lock = check(&from).unwrap().lock;

    // Recreate the files in the opposite order, under a different root.
    for (name, mode) in [("notes.txt", 0o400), ("part.toml", 0o700)] {
        let destination = to.join(name);
        fs::copy(from.join(name), &destination).unwrap();
        fs::set_permissions(destination, fs::Permissions::from_mode(mode)).unwrap();
    }
    fs::write(to.join("part.lock"), serde_json::to_vec(&lock).unwrap()).unwrap();
    assert_eq!(check(&to).unwrap().lock, lock);
    fs::write(to.join("part.toml"), HEADER.replace('\n', "\r\n")).unwrap();
    let problems = check(&to).unwrap_err();
    assert!(
        problems
            .iter()
            .any(|e| e.file == "part.toml" && e.message.contains("changed"))
    );

    // Pin the checkout policy that prevents this silent byte conversion.
    let attributes = include_str!("../../../.gitattributes");
    assert!(
        attributes
            .lines()
            .any(|line| line == "examples/parts/** text=auto eol=lf")
    );
    assert!(
        attributes
            .lines()
            .any(|line| line == "examples/parts/**/*.wasm binary")
    );
}
