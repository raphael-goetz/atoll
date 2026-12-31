//! Keep the outside service and every file listed in its lock together.
//! An explicit local build can refresh the binary after moving the lock aside.

#![cfg(test)]

use std::{fs, path::Path};

#[test]
fn validate_author_component() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let part = root.join("examples/parts/beacon-quests");
    let component = part.join("components/quests.wasm");
    let lock = part.join("part.lock");
    let build = std::env::var_os("ATOLL_BEACON_COMPONENT");
    let bytes = match &build {
        Some(path) => fs::read(root.join(path)).unwrap(),
        None => fs::read(&component).unwrap(),
    };
    let checkout = root.canonicalize().unwrap();
    let prefixes = [
        Some(checkout.into_os_string()),
        std::env::var_os("HOME"),
        std::env::var_os("CARGO_HOME"),
    ];
    for path in prefixes.iter().flatten() {
        let prefix = path.as_encoded_bytes();
        if prefix.len() < 2 {
            continue;
        }
        assert!(
            !bytes.windows(prefix.len()).any(|x| x == prefix),
            "Remap the build directory before sharing the component"
        );
    }
    if build.is_some() {
        assert!(
            !lock.exists(),
            "Move the reviewed lock aside before refreshing the fixture"
        );
        fs::create_dir_all(component.parent().unwrap()).unwrap();
        fs::write(&component, bytes).unwrap();
        let checked = atoll_part::check(&part).unwrap();
        fs::write(
            &lock,
            serde_json::to_string_pretty(&checked.lock).unwrap() + "\n",
        )
        .unwrap();
    }
    let checked = atoll_part::check(&part).unwrap();
    assert_eq!(
        serde_json::from_slice::<atoll_part::Lock>(&fs::read(lock).unwrap()).unwrap(),
        checked.lock
    );
}

#[test]
fn the_quest_exposes_completion_without_publishing_a_player_or_progress() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/parts/beacon-quests");
    let draft = atoll_part::check_draft(&dir, &[]).unwrap();
    let done = &draft.documents.facts["trail.finished"];
    assert_eq!(done.state, "trail.progress");
    assert_eq!(done.field, "/status");
    assert_eq!(done.equals.as_ref().unwrap(), "completed");
    assert_eq!(
        draft.documents.definitions["trail.completed"].json_schema["properties"]
            .as_object()
            .unwrap()
            .len(),
        1
    );
    let advance = &draft.documents.recipes["trail.advance"];
    assert_eq!(advance.steps[0].uses, "trail.qualify");
    assert_eq!(advance.steps[1].uses, "trail.quests.advance");
}
