//! A lock travels with a folder and covers only the files inside it.

#![cfg(unix)]

use std::{fs, os::unix::fs::PermissionsExt};

use atoll_part::check;

const HEADER: &str = "format = 1\nid = 'demo.folder'\nversion = '1.0.0'\nhost = '^1'\n";

#[test]
fn a_part_cannot_read_files_outside_its_directory_through_hard_links() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let root = base.join("part");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("part.toml"), HEADER).unwrap();
    fs::write(base.join("outside"), "Do not include").unwrap();
    fs::hard_link(base.join("outside"), root.join("notes.txt")).unwrap();
    let problems = check(&root).unwrap_err();
    assert!(
        problems
            .iter()
            .any(|e| e.file == "notes.txt" && e.message.contains("hard link"))
    );
}

#[cfg(target_os = "linux")]
#[test]
fn reading_a_folder_with_a_pipe_needs_no_writer() {
    use rustix::fs::{CWD, Mode, mkfifoat};

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    fs::write(root.join("part.toml"), HEADER).unwrap();
    // A blocking open would never reach the file-kind check.
    mkfifoat(CWD, root.join("pipe"), Mode::RUSR | Mode::WUSR).unwrap();
    let problems = check(&root).unwrap_err();
    assert!(
        problems
            .iter()
            .any(|e| e.file == "pipe" && e.message.contains("regular file"))
    );
}

#[test]
fn every_component_of_the_supplied_root_must_be_a_real_directory() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let root = base.join("real/part");
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("part.toml"), HEADER).unwrap();
    std::os::unix::fs::symlink("real", base.join("alias")).unwrap();
    assert!(check(&base.join("real/../real/part")).is_ok());
    for supplied in ["alias/part", "alias/../real/part"] {
        let problems = check(&base.join(supplied)).unwrap_err();
        assert!(
            problems
                .iter()
                .any(|e| e.file == "." && e.message.contains("link"))
        );
    }
}

#[test]
fn a_directory_cannot_stand_in_for_the_lock_or_manifest() {
    for name in ["part.lock", "part.toml"] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        if name == "part.lock" {
            fs::write(root.join("part.toml"), HEADER).unwrap();
        }
        fs::create_dir(root.join(name)).unwrap();
        let errors = check(&root).unwrap_err();
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert_eq!(errors[0].file, name);
        assert!(errors[0].message.contains("regular file"));
    }
}

#[test]
fn rejected_files_are_not_reported_as_missing() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    fs::write(root.join("part.toml"), vec![b' '; 65_537]).unwrap();
    let errors = check(&root).unwrap_err();
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].file, "part.toml");
    assert!(errors[0].message.contains("64 KiB"));

    fs::write(root.join("part.toml"), HEADER).unwrap();
    fs::write(root.join("notes.txt"), "A").unwrap();
    let lock = check(&root).unwrap().lock;
    fs::write(root.join("part.lock"), serde_json::to_vec(&lock).unwrap()).unwrap();
    fs::remove_file(root.join("notes.txt")).unwrap();
    std::os::unix::fs::symlink("part.toml", root.join("notes.txt")).unwrap();
    let errors = check(&root).unwrap_err();
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].file, "notes.txt");
    assert!(errors[0].message.contains("link"));
}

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

#[test]
fn a_rejected_contribution_is_not_reported_as_missing() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    fs::write(
        root.join("part.toml"),
        format!("{HEADER}[[provide]]\nkind='type'\nid='demo.entry'\nfile='entry.json'"),
    )
    .unwrap();
    std::os::unix::fs::symlink("part.toml", root.join("entry.json")).unwrap();
    let errors = check(&root).unwrap_err();
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(errors[0].message.contains("link"));
}
